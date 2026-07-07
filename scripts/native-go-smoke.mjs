import assert from "node:assert/strict";
import { mkdtemp, rm, stat } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

import { Client, StdioClientTransport } from "./mcp-stdio-client.mjs";

const root = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const nativeLauncher = resolve(root, "scripts", "windows-control-mcp-native.cmd");
const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-native-go-"));

const defaultToolNames = [
  "health",
  "capabilities.list",
  "provider.health",
  "observe.start",
  "observe.snapshot",
  "observe.events",
  "observe.stop",
  "automation.step",
  "target.resolve",
  "target.preview",
  "action.click",
  "action.scroll",
  "screenshot.capture",
  "window.list",
  "window.active",
  "clipboard.get"
];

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

const outputBudgetRequiredFields = [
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
  "status",
  "recommendedEvidenceLevel",
  "canReduceEvidenceLevel",
  "minimumEvidenceLevelReached"
];

function nativeEnv(overrides = {}) {
  const env = { ...process.env, WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir, ...overrides };
  if (!("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW" in overrides)) {
    delete env.WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW;
  }
  return env;
}

function createTransport(env) {
  return new StdioClientTransport({
    command: nativeLauncher,
    args: [],
    cwd: root,
    env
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

function assertObject(value, label) {
  assert.equal(value && typeof value === "object" && !Array.isArray(value), true, `${label} should be an object`);
  return value;
}

function assertToolSchema(tool) {
  const outputSchema = assertObject(tool.outputSchema, `${tool.name} outputSchema`);
  assert.equal(outputSchema.type, "object", `${tool.name} outputSchema type`);
  const properties = assertObject(outputSchema.properties, `${tool.name} outputSchema properties`);
  const required = Array.isArray(outputSchema.required) ? outputSchema.required : [];
  for (const field of toolResultRequiredFields) {
    assert.equal(required.includes(field), true, `${tool.name} outputSchema requires ${field}`);
    assertObject(properties[field], `${tool.name} outputSchema.${field}`);
  }

  const outputBudget = assertObject(properties.outputBudget, `${tool.name} outputBudget`);
  const outputBudgetProperties = assertObject(outputBudget.properties, `${tool.name} outputBudget properties`);
  const outputBudgetRequired = Array.isArray(outputBudget.required) ? outputBudget.required : [];
  for (const field of outputBudgetRequiredFields) {
    assert.equal(outputBudgetRequired.includes(field), true, `${tool.name} outputBudget requires ${field}`);
    assertObject(outputBudgetProperties[field], `${tool.name} outputBudget.${field}`);
  }
}

function assertAnnotations(tool) {
  const risk = tool._meta?.["windows-control-mcp/risk"];
  const readOnly = risk === "read" || risk === "observe";
  assert.equal(tool.annotations?.readOnlyHint, readOnly, `${tool.name} readOnlyHint`);
  assert.equal(tool.annotations?.destructiveHint, !readOnly, `${tool.name} destructiveHint`);
  assert.equal(tool.annotations?.idempotentHint, readOnly, `${tool.name} idempotentHint`);
  assert.equal(tool.annotations?.openWorldHint, tool._meta?.["windows-control-mcp/provider"] !== "core", `${tool.name} openWorldHint`);
}

function parsePayload(result, label) {
  const content = Array.isArray(result.content) ? result.content : [];
  assert.equal(content[0]?.type, "text", `${label} text content`);
  const payload = JSON.parse(content[0].text);
  assert.deepEqual(result.structuredContent, payload, `${label} structuredContent parity`);
  return payload;
}

async function defaultNativeSmoke() {
  return withClient("windows-control-mcp-native-default-smoke", nativeEnv(), async (client) => {
    const tools = await client.listTools();
    const names = tools.tools.map((tool) => tool.name);
    assert.deepEqual(names, defaultToolNames, "native default tools/list ordering");
    const toolsByName = new Map(tools.tools.map((tool) => [tool.name, tool]));

    for (const tool of tools.tools) {
      assertToolSchema(tool);
      assertAnnotations(tool);
      assert.equal(typeof tool._meta?.["windows-control-mcp/capability"], "string", `${tool.name} capability metadata`);
      assert.equal(typeof tool._meta?.["windows-control-mcp/provider"], "string", `${tool.name} provider metadata`);
      assert.equal(typeof tool._meta?.["windows-control-mcp/defaultVisible"], "boolean", `${tool.name} defaultVisible metadata`);
      assert.equal(tool.inputSchema?.properties?.evidenceLevel?.enum?.includes("summary"), true, `${tool.name} evidenceLevel schema`);
      assert.equal(tool.inputSchema?.properties?.maxOutputTokens?.minimum, 1, `${tool.name} maxOutputTokens schema`);
    }

    assert.equal(toolsByName.get("health")?._meta?.["windows-control-mcp/provider"], "core", "health provider metadata");
    assert.equal(toolsByName.get("window.list")?._meta?.["windows-control-mcp/provider"], "windows-go", "window.list provider metadata");
    assert.equal(toolsByName.get("window.active")?._meta?.["windows-control-mcp/provider"], "windows-go", "window.active provider metadata");
    assert.equal(toolsByName.get("clipboard.get")?._meta?.["windows-control-mcp/provider"], "windows-go", "clipboard.get provider metadata");
    assert.equal(toolsByName.has("workflow.run"), false, "workflow.run hidden by default");
    assert.equal(toolsByName.has("audit.query"), false, "audit.query hidden by default");

    const hiddenExec = await client.callTool({ name: "exec.run", arguments: { argv: ["whoami"] } });
    assert.equal(hiddenExec.isError, true, "exec.run hidden isError");
    const hiddenExecPayload = parsePayload(hiddenExec, "hidden exec.run");
    assert.equal(hiddenExecPayload.error.code, "capability_disabled", "exec.run hidden error code");

    const hiddenWorkflow = await client.callTool({
      name: "workflow.run",
      arguments: { dryRun: true, steps: [{ tool: "health", arguments: {} }] }
    });
    assert.equal(hiddenWorkflow.isError, true, "workflow.run hidden isError");
    const hiddenWorkflowPayload = parsePayload(hiddenWorkflow, "hidden workflow.run");
    assert.equal(hiddenWorkflowPayload.error.code, "capability_disabled", "workflow.run hidden error code");

    const hiddenAudit = await client.callTool({ name: "audit.query", arguments: {} });
    assert.equal(hiddenAudit.isError, true, "audit.query hidden isError");
    const hiddenAuditPayload = parsePayload(hiddenAudit, "hidden audit.query");
    assert.equal(hiddenAuditPayload.error.code, "capability_disabled", "audit.query hidden error code");
    assert.equal(hiddenAuditPayload.evidence.explicitEnvOnly, true, "audit.query explicit env evidence");
    assert.equal(hiddenAuditPayload.evidence.profileGateable, false, "audit.query profile gate evidence");

    const hiddenAdmin = await client.callTool({ name: "admin.request", arguments: { action: "inspect service state", reason: "native go smoke" } });
    assert.equal(hiddenAdmin.isError, true, "admin.request hidden isError");
    const hiddenAdminPayload = parsePayload(hiddenAdmin, "hidden admin.request");
    assert.equal(hiddenAdminPayload.error.code, "capability_disabled", "admin.request hidden error code");

    const hiddenClipboardSet = await client.callTool({ name: "clipboard.set", arguments: { text: "native go smoke" } });
    assert.equal(hiddenClipboardSet.isError, true, "clipboard.set hidden isError");
    const hiddenClipboardSetPayload = parsePayload(hiddenClipboardSet, "hidden clipboard.set");
    assert.equal(hiddenClipboardSetPayload.error.code, "capability_disabled", "clipboard.set hidden error code");

    const health = await client.callTool({ name: "health", arguments: { evidenceLevel: "debug", maxOutputTokens: 1 } });
    assert.equal(health.isError, false, "health isError");
    const healthPayload = parsePayload(health, "health");
    assert.equal(healthPayload.data.nativeRuntime, "go", "health native runtime");
    assert.equal(healthPayload.outputBudget.status, "over-budget", "health budget status");
    assert.equal(healthPayload.outputBudget.recommendedEvidenceLevel, "standard", "health budget recommendation");

    const capabilities = await client.callTool({ name: "capabilities.list", arguments: { evidenceLevel: "debug" } });
    assert.equal(capabilities.isError, false, "capabilities.list isError");
    const capabilitiesPayload = parsePayload(capabilities, "capabilities.list");
    assert.deepEqual(capabilitiesPayload.data.defaultTools, defaultToolNames, "capabilities defaultTools");
    assert.deepEqual(capabilitiesPayload.data.tools, defaultToolNames, "capabilities visible tools");

    const observeStart = await client.callTool({
      name: "observe.start",
      arguments: { ttlMs: 300000, includeWindowSummary: false, evidenceLevel: "debug" }
    });
    assert.equal(observeStart.isError, false, "observe.start isError");
    const observeStartPayload = parsePayload(observeStart, "observe.start");
    const sessionId = observeStartPayload.data.sessionId;
    assert.equal(typeof sessionId, "string", "observe.start sessionId");
    assert.equal(observeStartPayload.data.providerState, "lightweight", "observe.start providerState");
    assert.equal(observeStartPayload.data.budget.screenshotsStarted, 0, "observe.start screenshotsStarted");
    assert.equal(observeStartPayload.data.budget.fullUiaScansStarted, 0, "observe.start fullUiaScansStarted");
    assert.equal(observeStartPayload.data.budget.ocrJobsStarted, 0, "observe.start ocrJobsStarted");

    const observeSnapshot = await client.callTool({
      name: "observe.snapshot",
      arguments: { sessionId, evidenceLevel: "debug" }
    });
    assert.equal(observeSnapshot.isError, false, "observe.snapshot isError");
    const observeSnapshotPayload = parsePayload(observeSnapshot, "observe.snapshot");
    assert.equal(observeSnapshotPayload.data.sessionId, sessionId, "observe.snapshot sessionId");
    assert.equal(Array.isArray(observeSnapshotPayload.data.knownWindows), true, "observe.snapshot knownWindows");
    assert.equal(observeSnapshotPayload.data.budgetUsage.screenshotsStarted, 0, "observe.snapshot screenshotsStarted");

    const observeEvents = await client.callTool({
      name: "observe.events",
      arguments: { sessionId, cursor: 0, limit: 100, evidenceLevel: "debug" }
    });
    assert.equal(observeEvents.isError, false, "observe.events isError");
    const observeEventsPayload = parsePayload(observeEvents, "observe.events");
    assert.equal(observeEventsPayload.data.sessionId, sessionId, "observe.events sessionId");
    assert.equal(observeEventsPayload.data.nextCursor, 0, "observe.events nextCursor");
    assert.equal(observeEventsPayload.data.bounded, true, "observe.events bounded");

    const observeStop = await client.callTool({
      name: "observe.stop",
      arguments: { sessionId, evidenceLevel: "debug" }
    });
    assert.equal(observeStop.isError, false, "observe.stop isError");
    const observeStopPayload = parsePayload(observeStop, "observe.stop");
    assert.equal(observeStopPayload.data.stopped, true, "observe.stop stopped");

    const providerHealth = await client.callTool({
      name: "provider.health",
      arguments: { providers: ["windows-host"], evidenceLevel: "debug" }
    });
    assert.equal(providerHealth.isError, false, "provider.health isError");
    const providerPayload = parsePayload(providerHealth, "provider.health");
    const windowsHost = providerPayload.data.providers.find((item) => item.provider === "windows-host");
    assert.equal(Boolean(windowsHost), true, "provider.health includes windows-host");
    assert.equal(windowsHost.evidence.hostTransport, "in-process", "windows-host diagnostic transport is Go in-process");
    assert.equal(windowsHost.evidence.nativeRuntime, "go", "windows-host diagnostic runtime is Go");

    const windows = await client.callTool({ name: "window.list", arguments: { limit: 5, evidenceLevel: "debug" } });
    assert.equal(windows.isError, false, "window.list isError");
    const windowsPayload = parsePayload(windows, "window.list");
    assert.equal(windowsPayload.ok, true, "window.list ok");
    assert.equal(windowsPayload.data.limitedTo, 5, "window.list limitedTo");
    assert.equal(Array.isArray(windowsPayload.data.windows), true, "window.list windows");
    assert.equal(windowsPayload.evidence.provider, "windows-go", "window.list evidence provider");
    assert.equal(windowsPayload.evidence.hostTransport, "in-process", "window.list host transport");
    assert.equal(windowsPayload.evidence.mode, "go-win32", "window.list mode");
    assert.equal(windowsPayload.evidence.nativeHostRoute, true, "window.list native host route");

    const active = await client.callTool({ name: "window.active", arguments: { evidenceLevel: "debug" } });
    assert.equal(active.isError, false, "window.active isError");
    const activePayload = parsePayload(active, "window.active");
    assert.equal(activePayload.ok, true, "window.active ok");
    assert.equal(activePayload.evidence.provider, "windows-go", "window.active evidence provider");
    assert.equal(activePayload.evidence.hostTransport, "in-process", "window.active host transport");
    assert.equal(activePayload.evidence.mode, "go-win32", "window.active mode");
    assert.equal(activePayload.evidence.nativeHostRoute, true, "window.active native host route");
    const activeHandleHash = activePayload.data.active?.handleHash;
    assert.equal(typeof activeHandleHash, "string", "window.active handleHash");

    const screenshot = await client.callTool({
      name: "screenshot.capture",
      arguments: { windowHandleHash: activeHandleHash, evidenceLevel: "debug" }
    });
    assert.equal(screenshot.isError, false, "screenshot.capture isError");
    const screenshotPayload = parsePayload(screenshot, "screenshot.capture");
    assert.equal(screenshotPayload.ok, true, "screenshot.capture ok");
    assert.equal(screenshotPayload.data.artifactRef.startsWith("wcm-artifact://screenshot_"), true, "screenshot.capture artifactRef");
    assert.equal(screenshotPayload.data.captureReliable, false, "screenshot.capture captureReliable");
    assert.equal(screenshotPayload.data.fallbackRequired, true, "screenshot.capture fallbackRequired");
    assert.equal(screenshotPayload.evidence.provider, "windows-go", "screenshot.capture evidence provider");
    assert.equal(screenshotPayload.evidence.hostTransport, "in-process", "screenshot.capture host transport");
    assert.equal(screenshotPayload.evidence.mode, "go-win32", "screenshot.capture mode");
    assert.equal(screenshotPayload.evidence.nativeHostRoute, true, "screenshot.capture native host route");
    const screenshotFile = await stat(screenshotPayload.data.artifactPath);
    assert.ok(screenshotFile.size > 0, "screenshot.capture artifact bytes");

    const uiaMissingSelector = await client.callTool({
      name: "target.resolve",
      arguments: { kind: "uia", query: { windowHandleHash: activeHandleHash }, evidenceLevel: "debug" }
    });
    assert.equal(uiaMissingSelector.isError, true, "target.resolve uia selector isError");
    const uiaMissingSelectorPayload = parsePayload(uiaMissingSelector, "target.resolve uia missing selector");
    assert.equal(uiaMissingSelectorPayload.error.code, "validation_failed", "target.resolve uia missing selector code");
    assert.equal(uiaMissingSelectorPayload.evidence.provider, "windows-go", "target.resolve uia missing selector provider");
    assert.equal(uiaMissingSelectorPayload.evidence.hostTransport, "in-process", "target.resolve uia missing selector host transport");

    const uiaMissingTarget = await client.callTool({
      name: "target.resolve",
      arguments: { kind: "uia", query: { name: "windows-control-mcp-missing-uia-target" }, timeoutMs: 50, evidenceLevel: "debug" }
    });
    assert.equal(uiaMissingTarget.isError, true, "target.resolve uia missing target isError");
    const uiaMissingTargetPayload = parsePayload(uiaMissingTarget, "target.resolve uia missing target");
    assert.equal(uiaMissingTargetPayload.error.code, "target_not_found", "target.resolve uia missing target code");
    assert.equal(uiaMissingTargetPayload.evidence.provider, "windows-go", "target.resolve uia missing target provider");
    assert.equal(uiaMissingTargetPayload.evidence.hostTransport, "in-process", "target.resolve uia missing target host transport");

    const clipboard = await client.callTool({ name: "clipboard.get", arguments: { maxChars: 128, evidenceLevel: "debug" } });
    assert.equal(clipboard.isError, false, "clipboard.get isError");
    const clipboardPayload = parsePayload(clipboard, "clipboard.get");
    assert.equal(clipboardPayload.ok, true, "clipboard.get ok");
    assert.equal(clipboardPayload.data.clipboard.type, "text", "clipboard.get type");
    assert.equal(Object.hasOwn(clipboardPayload.data.clipboard, "text"), false, "clipboard.get omits text by default");
    assert.equal(clipboardPayload.evidence.provider, "windows-go", "clipboard.get evidence provider");
    assert.equal(clipboardPayload.evidence.hostTransport, "in-process", "clipboard.get host transport");
    assert.equal(clipboardPayload.evidence.mode, "go-win32", "clipboard.get mode");
    assert.equal(clipboardPayload.evidence.textLogged, false, "clipboard.get textLogged");
    assert.equal(clipboardPayload.evidence.includeText, false, "clipboard.get includeText");

    const target = await client.callTool({
      name: "target.resolve",
      arguments: {
        kind: "point",
        query: { x: 4, y: 5 },
        guardBounds: { left: 0, top: 0, width: 10, height: 10 },
        evidenceLevel: "debug"
      }
    });
    assert.equal(target.isError, false, "target.resolve point isError");
    const targetPayload = parsePayload(target, "target.resolve point");
    assert.equal(targetPayload.ok, true, "target.resolve point ok");
    assert.equal(targetPayload.data.route, "guarded-point", "target.resolve point route");
    assert.equal(targetPayload.data.actionEligible, false, "target.resolve point actionEligible");
    assert.equal(targetPayload.evidence.provider, "point-guard", "target.resolve point provider");

    const preview = await client.callTool({
      name: "target.preview",
      arguments: { targetId: targetPayload.data.targetId, evidenceLevel: "debug" }
    });
    assert.equal(preview.isError, false, "target.preview point isError");
    const previewPayload = parsePayload(preview, "target.preview point");
    assert.equal(previewPayload.ok, true, "target.preview point ok");
    assert.equal(previewPayload.data.targetId, targetPayload.data.targetId, "target.preview point targetId");
    assert.equal(previewPayload.data.providerEvidence.previewOnly, true, "target.preview point previewOnly");
    assert.equal(previewPayload.data.providerEvidence.captureReliable, false, "target.preview point captureReliable");

    const click = await client.callTool({
      name: "action.click",
      arguments: { targetId: targetPayload.data.targetId, evidenceLevel: "debug" }
    });
    assert.equal(click.isError, true, "action.click point isError");
    const clickPayload = parsePayload(click, "action.click point");
    assert.equal(clickPayload.error.code, "intrusive_fallback_required", "action.click point code");
    assert.equal(clickPayload.evidence.pointerMoved, false, "action.click point pointerMoved");

    const staleUiaClick = await client.callTool({
      name: "action.click",
      arguments: { targetId: "uia:missing-native-go-smoke-target", evidenceLevel: "debug" }
    });
    assert.equal(staleUiaClick.isError, true, "action.click stale uia isError");
    const staleUiaClickPayload = parsePayload(staleUiaClick, "action.click stale uia");
    assert.equal(staleUiaClickPayload.error.code, "stale_target", "action.click stale uia code");
    assert.equal(staleUiaClickPayload.evidence.provider, "windows-go", "action.click stale uia provider");

    const staleUiaScroll = await client.callTool({
      name: "action.scroll",
      arguments: { targetId: "uia:missing-native-go-smoke-target", direction: "down", evidenceLevel: "debug" }
    });
    assert.equal(staleUiaScroll.isError, true, "action.scroll stale uia isError");
    const staleUiaScrollPayload = parsePayload(staleUiaScroll, "action.scroll stale uia");
    assert.equal(staleUiaScrollPayload.error.code, "stale_target", "action.scroll stale uia code");
    assert.equal(staleUiaScrollPayload.evidence.provider, "windows-go", "action.scroll stale uia provider");

    const scroll = await client.callTool({
      name: "action.scroll",
      arguments: { targetId: targetPayload.data.targetId, direction: "down", evidenceLevel: "debug" }
    });
    assert.equal(scroll.isError, true, "action.scroll point isError");
    const scrollPayload = parsePayload(scroll, "action.scroll point");
    assert.equal(scrollPayload.error.code, "intrusive_fallback_required", "action.scroll point code");
    assert.equal(scrollPayload.evidence.pointerMoved, false, "action.scroll point pointerMoved");
    assert.equal(scrollPayload.evidence.direction, "down", "action.scroll point direction");

    return { defaultToolCount: names.length, observeStopped: observeStopPayload.data.stopped, windowCount: windowsPayload.data.windows.length, screenshotBytes: screenshotFile.size, uiaMissingCode: uiaMissingTargetPayload.error.code, clipboardType: clipboardPayload.data.clipboard.type, targetRoute: targetPayload.data.route, pointActionCode: clickPayload.error.code, staleUiaClickCode: staleUiaClickPayload.error.code, staleUiaScrollCode: staleUiaScrollPayload.error.code };
  });
}

async function auditNativeSmoke() {
  return withClient("windows-control-mcp-native-audit-smoke", nativeEnv({
    WINDOWS_CONTROL_MCP_ENABLE_ADMIN_REQUEST: "1",
    WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY: "1",
    WINDOWS_CONTROL_MCP_ENABLE_EXEC: "1"
  }), async (client) => {
    const tools = await client.listTools();
    const names = tools.tools.map((tool) => tool.name);
    assert.equal(names.includes("audit.query"), true, "audit.query visible when enabled");
    assert.equal(names.includes("admin.request"), true, "admin.request visible when enabled");
    assert.equal(names.includes("exec.run"), true, "exec.run visible when enabled");

    const emptyQuery = await client.callTool({
      name: "audit.query",
      arguments: { evidenceLevel: "debug" }
    });
    assert.equal(emptyQuery.isError, false, "audit.query enabled isError");
    const emptyQueryPayload = parsePayload(emptyQuery, "audit.query enabled");
    assert.equal(emptyQueryPayload.ok, true, "audit.query enabled ok");
    assert.equal(emptyQueryPayload.data.auditDirPresent, false, "audit.query empty dir presence");
    assert.equal(emptyQueryPayload.data.auditRecordCount, 0, "audit.query empty count");
    assert.deepEqual(emptyQueryPayload.data.auditRecords, [], "audit.query empty records");

    const admin = await client.callTool({
      name: "admin.request",
      arguments: {
        action: "inspect service state",
        acknowledgeIntrusive: true,
        reason: "native go smoke",
        expectedImpact: ["pending admin broker review"],
        evidenceLevel: "debug"
      }
    });
    assert.equal(admin.isError, false, "admin.request isError");
    const adminPayload = parsePayload(admin, "admin.request");
    assert.equal(adminPayload.ok, true, "admin.request ok");
    assert.equal(adminPayload.data.request.status, "pending", "admin.request status");
    assert.equal(adminPayload.evidence.noElevationPerformed, true, "admin.request no elevation");
    assert.equal(typeof adminPayload.evidence.auditId, "string", "admin.request audit id");

    const query = await client.callTool({
      name: "audit.query",
      arguments: { action: "admin.request", evidenceLevel: "debug" }
    });
    assert.equal(query.isError, false, "audit.query admin isError");
    const queryPayload = parsePayload(query, "audit.query admin");
    assert.equal(queryPayload.data.auditRecordCount, 1, "audit.query admin count");
    assert.equal(queryPayload.data.auditRecords[0].auditId, adminPayload.evidence.auditId, "audit.query admin audit id");
    assert.equal(queryPayload.data.auditRecords[0].outcome, "unknown", "audit.query admin outcome parity");

    const execRun = await client.callTool({
      name: "exec.run",
      arguments: {
        argv: [process.execPath, "-e", "console.log('native-exec')"],
        acknowledgeIntrusive: true,
        reason: "native go smoke",
        evidenceLevel: "debug"
      }
    });
    assert.equal(execRun.isError, false, "exec.run isError");
    const execPayload = parsePayload(execRun, "exec.run");
    assert.equal(execPayload.ok, true, "exec.run ok");
    assert.equal(execPayload.data.execution.shell, false, "exec.run shell");
    assert.equal(execPayload.data.execution.stdout.trim(), "native-exec", "exec.run stdout");
    assert.equal(execPayload.evidence.argvOnly, true, "exec.run argv-only");

    const execAudit = await client.callTool({
      name: "audit.query",
      arguments: { action: "exec.run", outcome: "success", evidenceLevel: "debug" }
    });
    assert.equal(execAudit.isError, false, "audit.query exec isError");
    const execAuditPayload = parsePayload(execAudit, "audit.query exec");
    assert.equal(execAuditPayload.data.auditRecordCount, 1, "audit.query exec count");
    assert.equal(execAuditPayload.data.auditRecords[0].auditId, execPayload.data.auditId, "audit.query exec audit id");

    return { auditToolCount: names.length, auditRecordCount: queryPayload.data.auditRecordCount, adminRequestId: adminPayload.data.request.id, execAuditId: execPayload.data.auditId };
  });
}

async function hiddenBoundarySmoke() {
  const devAutoResult = await withClient("windows-control-mcp-native-hidden-boundary-smoke", nativeEnv({
    WINDOWS_CONTROL_MCP_PROFILE: "dev-auto",
    WINDOWS_CONTROL_MCP_MAA_MOCK: "1",
    WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION: "1"
  }), async (client) => {
    const tools = await client.listTools();
    const names = tools.tools.map((tool) => tool.name);
    const toolsByName = new Map(tools.tools.map((tool) => [tool.name, tool]));
    for (const name of [
      "clipboard.set",
      "window.focus",
      "window.restore",
      "input.type",
      "input.key",
      "pointer.move",
      "pointer.click",
      "dom.find",
      "action.setValue",
      "action.select",
      "maa.run"
    ]) {
      assert.equal(names.includes(name), true, `${name} visible in dev-auto`);
    }
    assert.equal(toolsByName.get("input.type")?._meta?.["windows-control-mcp/provider"], "windows-go", "input.type provider metadata");
    assert.equal(toolsByName.get("input.key")?._meta?.["windows-control-mcp/provider"], "windows-go", "input.key provider metadata");
    assert.equal(toolsByName.get("pointer.move")?._meta?.["windows-control-mcp/provider"], "windows-go", "pointer.move provider metadata");
    assert.equal(toolsByName.get("pointer.click")?._meta?.["windows-control-mcp/provider"], "windows-go", "pointer.click provider metadata");
    assert.equal(names.includes("audit.query"), false, "audit.query remains explicit env-only in dev-auto");

    const cases = [
      { name: "clipboard.set", arguments: {}, errorCode: "validation_failed", provider: "windows-go" },
      { name: "window.focus", arguments: {}, errorCode: "validation_failed", provider: "windows-go" },
      { name: "window.restore", arguments: {}, errorCode: "validation_failed", provider: "windows-go" },
      { name: "dom.find", arguments: { selector: "#unit" }, errorCode: "provider_unavailable", provider: "dom", endpointConfigured: false },
      { name: "action.setValue", arguments: { targetId: "dom:unit", value: "alpha" }, errorCode: "stale_target", provider: "dom", valueLength: 5 },
      { name: "action.select", arguments: { targetId: "dom:unit", value: "alpha" }, errorCode: "stale_target", provider: "dom", valueLength: 5 }
    ];

    for (const item of cases) {
      const result = await client.callTool({ name: item.name, arguments: { ...item.arguments, evidenceLevel: "debug" } });
      assert.equal(result.isError, true, `${item.name} boundary isError`);
      const payload = parsePayload(result, `${item.name} boundary`);
      assert.equal(payload.ok, false, `${item.name} boundary ok`);
      assert.notEqual(payload.error.message.includes("No native Go handler registered"), true, `${item.name} must not use generic not-ported handler`);
      assert.equal(payload.error.code, item.errorCode, `${item.name} error code`);
      assert.equal(payload.evidence.provider, item.provider, `${item.name} provider`);
      assert.equal(payload.evidence.nativeRuntime, "go", `${item.name} native runtime`);
      if (Object.hasOwn(item, "endpointConfigured")) {
        assert.equal(payload.evidence.endpointConfigured, item.endpointConfigured, `${item.name} endpoint configured`);
      }
      if (Object.hasOwn(item, "valueLength")) {
        assert.equal(payload.evidence.valueLength, item.valueLength, `${item.name} valueLength`);
      }
      if (item.nativeStatus) {
        assert.equal(payload.evidence.nativeStatus, item.nativeStatus, `${item.name} nativeStatus`);
      } else {
        assert.notEqual(payload.evidence.nativeStatus, "provider-not-ported", `${item.name} old provider nativeStatus`);
      }
      assert.notEqual(payload.evidence.nativeStatus, "provider-action-not-ported", `${item.name} old provider-action nativeStatus`);
      assert.notEqual(payload.evidence.nativeStatus, "not-ported", `${item.name} generic nativeStatus`);
    }

    const maaHealth = await client.callTool({
      name: "provider.health",
      arguments: { providers: ["maa"], evidenceLevel: "debug" }
    });
    assert.equal(maaHealth.isError, false, "provider.health maa isError");
    const maaHealthPayload = parsePayload(maaHealth, "provider.health maa");
    const maaProvider = maaHealthPayload.data.providers.find((item) => item.provider === "maa");
    assert.equal(maaProvider.status, "available", "provider.health maa status");
    assert.equal(maaProvider.evidence.mode, "mock", "provider.health maa mode");

    const maaText = await client.callTool({
      name: "target.resolve",
      arguments: {
        kind: "text",
        query: {
          text: "Start",
          bounds: { left: 10, top: 20, width: 140, height: 48 },
          windowHandleHash: "mock-window"
        },
        evidenceLevel: "debug"
      }
    });
    assert.equal(maaText.isError, false, "target.resolve maa text isError");
    const maaTextPayload = parsePayload(maaText, "target.resolve maa text");
    assert.equal(maaTextPayload.data.route, "maa-ocr", "target.resolve maa text route");
    assert.equal(maaTextPayload.data.actionEligible, true, "target.resolve maa text actionEligible");
    assert.equal(maaTextPayload.data.maa.captureReliable, false, "target.resolve maa text captureReliable");

    const maaImage = await client.callTool({
      name: "target.resolve",
      arguments: {
        kind: "image",
        query: {
          templateRef: "mock-template",
          bounds: { left: 30, top: 40, width: 160, height: 60 },
          windowHandleHash: "mock-window"
        },
        evidenceLevel: "debug"
      }
    });
    assert.equal(maaImage.isError, false, "target.resolve maa image isError");
    const maaImagePayload = parsePayload(maaImage, "target.resolve maa image");
    assert.equal(maaImagePayload.data.route, "maa-template", "target.resolve maa image route");
    assert.equal(maaImagePayload.data.actionEligible, true, "target.resolve maa image actionEligible");

    const maaPreview = await client.callTool({
      name: "target.preview",
      arguments: { targetId: maaTextPayload.data.targetId, evidenceLevel: "debug" }
    });
    assert.equal(maaPreview.isError, false, "target.preview maa isError");
    const maaPreviewPayload = parsePayload(maaPreview, "target.preview maa");
    assert.equal(maaPreviewPayload.data.providerEvidence.captureReliable, false, "target.preview maa captureReliable");
    assert.equal(maaPreviewPayload.data.providerEvidence.mode, "mock", "target.preview maa mode");

    const maaClick = await client.callTool({
      name: "action.click",
      arguments: { targetId: maaTextPayload.data.targetId, evidenceLevel: "debug" }
    });
    assert.equal(maaClick.isError, false, "action.click maa isError");
    const maaClickPayload = parsePayload(maaClick, "action.click maa");
    assert.equal(maaClickPayload.data.route, "maa", "action.click maa route");
    assert.equal(maaClickPayload.evidence.pointerMoved, false, "action.click maa pointerMoved");
    assert.equal(maaClickPayload.evidence.foregroundChanged, false, "action.click maa foregroundChanged");

    const maaScroll = await client.callTool({
      name: "action.scroll",
      arguments: { targetId: maaImagePayload.data.targetId, direction: "down", amount: 2, evidenceLevel: "debug" }
    });
    assert.equal(maaScroll.isError, false, "action.scroll maa isError");
    const maaScrollPayload = parsePayload(maaScroll, "action.scroll maa");
    assert.equal(maaScrollPayload.data.route, "maa", "action.scroll maa route");
    assert.equal(maaScrollPayload.evidence.pointerMoved, false, "action.scroll maa pointerMoved");
    assert.equal(maaScrollPayload.evidence.foregroundChanged, false, "action.scroll maa foregroundChanged");

    const maaScreenshot = await client.callTool({
      name: "screenshot.capture",
      arguments: { targetId: maaTextPayload.data.targetId, evidenceLevel: "debug" }
    });
    assert.equal(maaScreenshot.isError, false, "screenshot.capture maa isError");
    const maaScreenshotPayload = parsePayload(maaScreenshot, "screenshot.capture maa");
    assert.equal(maaScreenshotPayload.data.captureMethod, "maa-mock-background", "screenshot.capture maa method");
    assert.equal(maaScreenshotPayload.data.captureReliable, false, "screenshot.capture maa captureReliable");
    assert.equal(maaScreenshotPayload.data.fallbackRequired, true, "screenshot.capture maa fallbackRequired");
    const maaScreenshotFile = await stat(maaScreenshotPayload.data.artifactPath);
    assert.ok(maaScreenshotFile.size > 0, "screenshot.capture maa artifact bytes");

    const maaDryRun = await client.callTool({
      name: "maa.run",
      arguments: {
        pipeline: {
          tasks: [
            { action: "Click", target: "Start" },
            { action: "Wait", ms: 100 }
          ]
        },
        expectedImpact: ["maaPipelineTask"],
        reason: "native go smoke",
        evidenceLevel: "debug"
      }
    });
    assert.equal(maaDryRun.isError, false, "maa.run dry-run isError");
    const maaDryRunPayload = parsePayload(maaDryRun, "maa.run dry-run");
    assert.equal(maaDryRunPayload.data.pipeline.dryRun, true, "maa.run dry-run flag");
    assert.equal(maaDryRunPayload.evidence.actionCount, 2, "maa.run actionCount");
    assert.equal(Array.isArray(maaDryRunPayload.evidence.blockedActions), true, "maa.run blockedActions array");

    const maaBlocked = await client.callTool({
      name: "maa.run",
      arguments: {
        pipeline: { tasks: [{ action: "Command", command: "whoami" }] },
        expectedImpact: ["maaPipelineTask"],
        reason: "native go smoke",
        evidenceLevel: "debug"
      }
    });
    assert.equal(maaBlocked.isError, true, "maa.run blocked isError");
    const maaBlockedPayload = parsePayload(maaBlocked, "maa.run blocked");
    assert.equal(maaBlockedPayload.error.code, "validation_failed", "maa.run blocked code");
    assert.equal(maaBlockedPayload.evidence.blockedActions.length, 1, "maa.run blocked actions");

    const staleUiaSetValue = await client.callTool({
      name: "action.setValue",
      arguments: { targetId: "uia:missing-native-go-smoke-target", value: "alpha", evidenceLevel: "debug" }
    });
    assert.equal(staleUiaSetValue.isError, true, "action.setValue stale uia isError");
    const staleUiaSetValuePayload = parsePayload(staleUiaSetValue, "action.setValue stale uia");
    assert.equal(staleUiaSetValuePayload.error.code, "stale_target", "action.setValue stale uia code");
    assert.equal(staleUiaSetValuePayload.evidence.provider, "windows-go", "action.setValue stale uia provider");
    assert.equal(staleUiaSetValuePayload.evidence.valueLength, 5, "action.setValue stale uia valueLength");

    const staleUiaSelect = await client.callTool({
      name: "action.select",
      arguments: { targetId: "uia:missing-native-go-smoke-target", value: "alpha", evidenceLevel: "debug" }
    });
    assert.equal(staleUiaSelect.isError, true, "action.select stale uia isError");
    const staleUiaSelectPayload = parsePayload(staleUiaSelect, "action.select stale uia");
    assert.equal(staleUiaSelectPayload.error.code, "stale_target", "action.select stale uia code");
    assert.equal(staleUiaSelectPayload.evidence.provider, "windows-go", "action.select stale uia provider");
    assert.equal(staleUiaSelectPayload.evidence.valueLength, 5, "action.select stale uia valueLength");

    return { hiddenBoundaryToolCount: names.length, hiddenBoundaryCaseCount: cases.length, maaTargetRoute: maaTextPayload.data.route, maaScreenshotBytes: maaScreenshotFile.size, maaPipelineActionCount: maaDryRunPayload.evidence.actionCount, staleUiaSetValueCode: staleUiaSetValuePayload.error.code, staleUiaSelectCode: staleUiaSelectPayload.error.code };
  });

  const intrusiveGateResult = await withClient("windows-control-mcp-native-intrusive-gate-smoke", nativeEnv({
    WINDOWS_CONTROL_MCP_ENABLE_INTRUSIVE_POINTER: "1",
    WINDOWS_CONTROL_MCP_ENABLE_INTRUSIVE_KEYBOARD: "1"
  }), async (client) => {
    const tools = await client.listTools();
    const names = tools.tools.map((tool) => tool.name);
    assert.equal(names.includes("pointer.move"), true, "pointer.move visible when explicitly enabled");
    assert.equal(names.includes("input.type"), true, "input.type visible when explicitly enabled");
    const result = await client.callTool({
      name: "pointer.move",
      arguments: { x: 1, y: 1, evidenceLevel: "debug" }
    });
    assert.equal(result.isError, true, "pointer.move acknowledgement gate isError");
    const payload = parsePayload(result, "pointer.move acknowledgement gate");
    assert.equal(payload.ok, false, "pointer.move acknowledgement gate ok");
    assert.equal(payload.error.code, "intrusive_ack_required", "pointer.move acknowledgement gate error");
    assert.equal(payload.evidence.provider, "windows-go", "pointer.move acknowledgement provider");
    assert.equal(payload.evidence.nativeStatus, "go-win32-intrusive-action-gated", "pointer.move acknowledgement nativeStatus");
    assert.equal(payload.evidence.recoverySummary.nextInputPath, "acknowledgeIntrusive", "pointer.move acknowledgement next input");

    const keyboardResult = await client.callTool({
      name: "input.type",
      arguments: { text: "unit", evidenceLevel: "debug" }
    });
    assert.equal(keyboardResult.isError, true, "input.type acknowledgement gate isError");
    const keyboardPayload = parsePayload(keyboardResult, "input.type acknowledgement gate");
    assert.equal(keyboardPayload.ok, false, "input.type acknowledgement gate ok");
    assert.equal(keyboardPayload.error.code, "intrusive_ack_required", "input.type acknowledgement gate error");
    assert.equal(keyboardPayload.evidence.provider, "windows-go", "input.type acknowledgement provider");
    assert.equal(keyboardPayload.evidence.nativeStatus, "go-win32-intrusive-action-gated", "input.type acknowledgement nativeStatus");
    assert.equal(keyboardPayload.evidence.recoverySummary.nextInputPath, "acknowledgeIntrusive", "input.type acknowledgement next input");
    return { intrusiveGateToolCount: names.length };
  });

  return { ...devAutoResult, ...intrusiveGateResult };
}

async function workflowNativeSmoke() {
  return withClient("windows-control-mcp-native-workflow-smoke", nativeEnv({ WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW: "1" }), async (client) => {
    const tools = await client.listTools();
    const names = tools.tools.map((tool) => tool.name);
    assert.equal(names.includes("workflow.run"), true, "workflow.run visible when enabled");

    const automation = await client.callTool({
      name: "automation.step",
      arguments: {
        dryRun: true,
        resolve: { kind: "point", query: { x: 10, y: 12 } },
        action: { type: "click" },
        reason: "native go smoke"
      }
    });
    assert.equal(automation.isError, false, "automation.step dryRun isError");
    const automationPayload = parsePayload(automation, "automation.step dryRun");
    assert.equal(automationPayload.ok, true, "automation.step dryRun ok");
    assert.equal(Object.hasOwn(automationPayload, "data"), false, "automation.step summary omits data");
    assert.equal(automationPayload.summary.dryRun, true, "automation.step dryRun flag");
    assert.equal(Object.hasOwn(automationPayload.summary, "stepsRun"), false, "automation.step should not expose workflow stepsRun");
    assert.equal(automationPayload.summary.recoverySummary.action, "submit-plan", "automation.step recovery action");
    assert.equal(automationPayload.summary.recoverySummary.nextInputPath, "expectedPlanId", "automation.step next input path");
    assert.equal(automationPayload.summary.recoverySummary.nextInputValue, automationPayload.summary.planId, "automation.step next input value");
    assert.equal(automationPayload.summary.executionSummary.stepsRun, 0, "automation.step execution stepsRun");

    const automationClickBlocked = await client.callTool({
      name: "automation.step",
      arguments: {
        dryRun: false,
        resolve: { kind: "point", query: { x: 10, y: 12 }, guardBounds: { left: 0, top: 0, width: 30, height: 30 } },
        action: { type: "click" },
        budget: { maxSteps: 2, maxScreenshots: 0 },
        evidenceLevel: "debug",
        reason: "native go smoke"
      }
    });
    assert.equal(automationClickBlocked.isError, true, "automation.step click preflight isError");
    const automationClickBlockedPayload = parsePayload(automationClickBlocked, "automation.step click preflight");
    assert.equal(automationClickBlockedPayload.ok, false, "automation.step click preflight ok");
    assert.equal(automationClickBlockedPayload.error.code, "intrusive_fallback_required", "automation.step click preflight code");
    assert.equal(automationClickBlockedPayload.evidence.nativeStatus, "semantic-action-executor", "automation.step click preflight nativeStatus");
    assert.equal(automationClickBlockedPayload.evidence.actionPreflight, "actionEligibility", "automation.step click preflight state");
    assert.equal(automationClickBlockedPayload.evidence.stepSummary.runCount, 2, "automation.step click preflight run count");

    const automationPreviewPlan = await client.callTool({
      name: "automation.step",
      arguments: {
        dryRun: true,
        resolve: { kind: "window-region", bounds: { left: 1, top: 2, width: 30, height: 40 } },
        action: { type: "preview" },
        budget: { maxSteps: 2, maxScreenshots: 0 },
        reason: "native go smoke"
      }
    });
    assert.equal(automationPreviewPlan.isError, false, "automation.step preview dryRun isError");
    const automationPreviewPlanPayload = parsePayload(automationPreviewPlan, "automation.step preview dryRun");
    assert.equal(automationPreviewPlanPayload.ok, true, "automation.step preview dryRun ok");
    assert.equal(automationPreviewPlanPayload.summary.dryRun, true, "automation.step preview dryRun flag");
    assert.equal(automationPreviewPlanPayload.summary.recoverySummary.nextInputValue, automationPreviewPlanPayload.summary.planId, "automation.step preview next input value");

    const automationPreview = await client.callTool({
      name: "automation.step",
      arguments: {
        dryRun: false,
        expectedPlanId: automationPreviewPlanPayload.summary.planId,
        resolve: { kind: "window-region", bounds: { left: 1, top: 2, width: 30, height: 40 } },
        action: { type: "preview" },
        budget: { maxSteps: 2, maxScreenshots: 0 },
        reason: "native go smoke"
      }
    });
    assert.equal(automationPreview.isError, false, "automation.step preview execute isError");
    const automationPreviewPayload = parsePayload(automationPreview, "automation.step preview execute");
    assert.equal(automationPreviewPayload.ok, true, "automation.step preview execute ok");
    assert.equal(Object.hasOwn(automationPreviewPayload, "data"), false, "automation.step preview summary omits data");
    assert.equal(automationPreviewPayload.summary.dryRun, false, "automation.step preview execute dryRun flag");
    assert.equal(automationPreviewPayload.summary.stepsRun, 2, "automation.step preview execute stepsRun");
    assert.equal(automationPreviewPayload.summary.executionSummary.state, "completed", "automation.step preview execute state");
    assert.equal(automationPreviewPayload.summary.executionSummary.stepsRun, 2, "automation.step preview execution summary stepsRun");
    assert.equal(automationPreviewPayload.summary.stepSummary.runCount, 2, "automation.step preview run count");
    assert.equal(automationPreviewPayload.summary.stepSummary.failedCount, 0, "automation.step preview failed count");
    assert.equal(automationPreviewPayload.summary.auditRequired, false, "automation.step preview audit required");
    assert.equal(typeof automationPreviewPayload.summary.targetId, "string", "automation.step preview target id");

    const automationVerifyPlan = await client.callTool({
      name: "automation.step",
      arguments: {
        dryRun: true,
        resolve: { kind: "window-region", bounds: { left: 3, top: 4, width: 20, height: 25 } },
        action: { type: "preview" },
        verify: { expected: { route: "window-region", actionType: "preview", actionProvider: "resolver", previewCaptureReliable: false } },
        budget: { maxSteps: 3, maxScreenshots: 0 },
        idempotencyKey: "native-go-smoke-preview-verify",
        reason: "native go smoke"
      }
    });
    assert.equal(automationVerifyPlan.isError, false, "automation.step verify dryRun isError");
    const automationVerifyPlanPayload = parsePayload(automationVerifyPlan, "automation.step verify dryRun");
    assert.equal(automationVerifyPlanPayload.ok, true, "automation.step verify dryRun ok");
    assert.equal(automationVerifyPlanPayload.summary.verificationStatus, "not-run", "automation.step verify dryRun verification status");
    assert.equal(automationVerifyPlanPayload.summary.auditRequired, true, "automation.step verify dryRun audit required");

    const automationVerify = await client.callTool({
      name: "automation.step",
      arguments: {
        dryRun: false,
        expectedPlanId: automationVerifyPlanPayload.summary.planId,
        resolve: { kind: "window-region", bounds: { left: 3, top: 4, width: 20, height: 25 } },
        action: { type: "preview" },
        verify: { expected: { route: "window-region", actionType: "preview", actionProvider: "resolver", previewCaptureReliable: false } },
        budget: { maxSteps: 3, maxScreenshots: 0 },
        idempotencyKey: "native-go-smoke-preview-verify",
        reason: "native go smoke"
      }
    });
    assert.equal(automationVerify.isError, false, "automation.step verify execute isError");
    const automationVerifyPayload = parsePayload(automationVerify, "automation.step verify execute");
    assert.equal(automationVerifyPayload.ok, true, "automation.step verify execute ok");
    assert.equal(automationVerifyPayload.summary.verificationStatus, "passed", "automation.step verify status");
    assert.equal(automationVerifyPayload.summary.verificationCheckCount, 4, "automation.step verify check count");
    assert.equal(automationVerifyPayload.summary.stepsRun, 3, "automation.step verify stepsRun");
    assert.equal(automationVerifyPayload.summary.stepSummary.runCount, 3, "automation.step verify run count");
    assert.equal(automationVerifyPayload.summary.auditRequired, true, "automation.step verify audit required");
    assert.equal(typeof automationVerifyPayload.evidence.auditId, "string", "automation.step verify audit id");

    const automationScreenshotActive = await client.callTool({ name: "window.active", arguments: { evidenceLevel: "debug" } });
    assert.equal(automationScreenshotActive.isError, false, "automation.step screenshot window.active isError");
    const automationScreenshotActivePayload = parsePayload(automationScreenshotActive, "automation.step screenshot window.active");
    const automationScreenshotHandleHash = automationScreenshotActivePayload.data.active?.handleHash;
    assert.equal(typeof automationScreenshotHandleHash, "string", "automation.step screenshot active handle");

    const automationScreenshotPlan = await client.callTool({
      name: "automation.step",
      arguments: {
        dryRun: true,
        resolve: { kind: "window-region", windowHandleHash: automationScreenshotHandleHash, bounds: { left: 4, top: 5, width: 24, height: 28 } },
        action: { type: "preview" },
        verify: { screenshot: true, expected: { actionType: "preview", screenshotCaptureReliable: false } },
        budget: { maxSteps: 4, maxScreenshots: 1 },
        idempotencyKey: "native-go-smoke-preview-screenshot",
        reason: "native go smoke"
      }
    });
    assert.equal(automationScreenshotPlan.isError, false, "automation.step screenshot dryRun isError");
    const automationScreenshotPlanPayload = parsePayload(automationScreenshotPlan, "automation.step screenshot dryRun");
    assert.equal(automationScreenshotPlanPayload.ok, true, "automation.step screenshot dryRun ok");
    assert.equal(automationScreenshotPlanPayload.summary.auditRequired, true, "automation.step screenshot dryRun audit required");
    assert.equal(automationScreenshotPlanPayload.summary.plannedScreenshots, 1, "automation.step screenshot dryRun planned screenshots");

    const automationScreenshot = await client.callTool({
      name: "automation.step",
      arguments: {
        dryRun: false,
        expectedPlanId: automationScreenshotPlanPayload.summary.planId,
        resolve: { kind: "window-region", windowHandleHash: automationScreenshotHandleHash, bounds: { left: 4, top: 5, width: 24, height: 28 } },
        action: { type: "preview" },
        verify: { screenshot: true, expected: { actionType: "preview", screenshotCaptureReliable: false } },
        budget: { maxSteps: 4, maxScreenshots: 1 },
        idempotencyKey: "native-go-smoke-preview-screenshot",
        reason: "native go smoke"
      }
    });
    assert.equal(automationScreenshot.isError, false, "automation.step screenshot execute isError");
    const automationScreenshotPayload = parsePayload(automationScreenshot, "automation.step screenshot execute");
    assert.equal(automationScreenshotPayload.ok, true, "automation.step screenshot execute ok");
    assert.equal(automationScreenshotPayload.summary.verificationStatus, "passed", "automation.step screenshot verification status");
    assert.equal(automationScreenshotPayload.summary.verificationCheckCount, 2, "automation.step screenshot verification check count");
    assert.equal(automationScreenshotPayload.summary.stepsRun, 4, "automation.step screenshot stepsRun");
    assert.equal(automationScreenshotPayload.summary.stepSummary.runCount, 4, "automation.step screenshot run count");
    assert.equal(automationScreenshotPayload.summary.auditRequired, true, "automation.step screenshot audit required");
    assert.equal(typeof automationScreenshotPayload.evidence.auditId, "string", "automation.step screenshot audit id");

    const workflowPlan = await client.callTool({
      name: "workflow.run",
      arguments: {
        dryRun: true,
        acknowledgeIntrusive: true,
        steps: [
          { tool: "health", arguments: {} },
          { tool: "capabilities.list", arguments: {} }
        ],
        reason: "native go smoke"
      }
    });
    assert.equal(workflowPlan.isError, false, "workflow.run dryRun isError");
    const workflowPayload = parsePayload(workflowPlan, "workflow.run dryRun");
    assert.equal(workflowPayload.ok, true, "workflow.run dryRun ok");
    assert.equal(Object.hasOwn(workflowPayload, "data"), false, "workflow.run summary omits data");
    assert.equal(workflowPayload.summary.dryRun, true, "workflow.run dryRun flag");
    assert.equal(workflowPayload.summary.stepsRun, 0, "workflow.run stepsRun");
    assert.equal(workflowPayload.summary.stepSummary.plannedCount, 2, "workflow.run planned count");
    assert.deepEqual(workflowPayload.summary.stepSummary.plannedToolsPreview, ["health", "capabilities.list"], "workflow.run planned tools");
    assert.equal(workflowPayload.summary.recoverySummary.action, "submit-plan", "workflow.run recovery action");
    assert.equal(workflowPayload.summary.recoverySummary.nextInputPath, "expectedPlanId", "workflow.run next input path");
    assert.equal(workflowPayload.summary.recoverySummary.nextInputValue, workflowPayload.summary.planId, "workflow.run next input value");

    const workflow = await client.callTool({
      name: "workflow.run",
      arguments: {
        acknowledgeIntrusive: true,
        steps: [
          { tool: "health", arguments: {} },
          { tool: "capabilities.list", arguments: {} }
        ],
        expectedPlanId: workflowPayload.summary?.planId,
        reason: "native go smoke"
      }
    });
    assert.equal(workflow.isError, false, "workflow.run execute isError");
    const executedWorkflowPayload = parsePayload(workflow, "workflow.run execute");
    assert.equal(executedWorkflowPayload.ok, true, "workflow.run execute ok");
    assert.equal(Object.hasOwn(executedWorkflowPayload, "data"), false, "workflow.run execute summary omits data");
    assert.equal(executedWorkflowPayload.summary.dryRun, false, "workflow.run execute dryRun flag");
    assert.equal(executedWorkflowPayload.summary.stepsRun, 2, "workflow.run execute stepsRun");
    assert.equal(executedWorkflowPayload.summary.stepSummary.runCount, 2, "workflow.run execute run count");
    assert.equal(executedWorkflowPayload.summary.executionSummary.state, "completed", "workflow.run execute state");
    assert.equal(typeof executedWorkflowPayload.evidence.auditId, "string", "workflow.run execute audit id");

    return { workflowToolCount: names.length, automationPlanId: automationPayload.summary.planId, automationPreviewPlanId: automationPreviewPlanPayload.summary.planId, automationVerifyPlanId: automationVerifyPlanPayload.summary.planId, automationVerifyAuditId: automationVerifyPayload.evidence.auditId, automationScreenshotPlanId: automationScreenshotPlanPayload.summary.planId, automationScreenshotAuditId: automationScreenshotPayload.evidence.auditId, workflowPlanId: workflowPayload.summary.planId, workflowAuditId: executedWorkflowPayload.evidence.auditId };
  });
}

try {
  const defaultResult = await defaultNativeSmoke();
  const auditResult = await auditNativeSmoke();
  const hiddenBoundaryResult = await hiddenBoundarySmoke();
  const workflowResult = await workflowNativeSmoke();

  console.log(JSON.stringify({ step: "native-go-smoke-ok", runtimeDir, ...defaultResult, ...hiddenBoundaryResult, ...auditResult, ...workflowResult }));
} finally {
  await rm(runtimeDir, { recursive: true, force: true });
}
