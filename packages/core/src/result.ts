import { randomUUID } from "node:crypto";

import type { EvidenceLevel, JsonObject, ToolDefinition, ToolError, ToolErrorCode, ToolResult } from "./types.js";

export function nowMs(): number {
  return Date.now();
}

export function traceId(): string {
  return randomUUID();
}

function asObject(value: unknown): JsonObject {
  return value && typeof value === "object" && !Array.isArray(value) ? value as JsonObject : {};
}

function pick(source: JsonObject, keys: string[]): JsonObject {
  return Object.fromEntries(keys.filter((key) => key in source).map((key) => [key, source[key]]));
}

function pickScalars(source: JsonObject, keys: string[]): JsonObject {
  return Object.fromEntries(keys
    .filter((key) => typeof source[key] === "number" || typeof source[key] === "boolean" || source[key] === null)
    .map((key) => [key, source[key]]));
}

function pickBoundedTextFields(source: JsonObject, keys: string[], limit = 80): JsonObject {
  const summary: JsonObject = {};
  for (const key of keys) {
    addBoundedTextField(summary, source, key, limit);
  }
  return summary;
}

function stringItems(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : [];
}

function summarizeCheckValue(value: unknown): unknown {
  if (typeof value === "string") {
    return value.length <= 80 ? value : { type: "string", length: value.length, preview: value.slice(0, 80) };
  }
  if (typeof value === "number" || typeof value === "boolean" || value === null || value === undefined) {
    return value;
  }
  if (Array.isArray(value)) {
    return { type: "array", length: value.length };
  }
  if (typeof value === "object") {
    const object = asObject(value);
    const keys = Object.keys(object);
    return { type: "object", keyCount: keys.length, keysPreview: previewStringItems(keys, 8) };
  }
  return String(value);
}

function summarizeObjectShape(value: unknown, keyLimit = 8): JsonObject | undefined {
  const object = asObject(value);
  const keys = Object.keys(object);
  if (keys.length === 0) {
    return undefined;
  }
  return { type: "object", keyCount: keys.length, keysPreview: previewStringItems(keys, keyLimit) };
}

function summarizeVerificationCheck(check: JsonObject): JsonObject {
  const summary = pickScalars(check, ["passed"]);
  addBoundedTextField(summary, check, "name", 80);
  for (const key of ["expected", "expectedMinimum", "expectedMaximum", "actual"]) {
    if (key in check) {
      summary[key] = summarizeCheckValue(check[key]);
    }
  }
  return summary;
}

function summarizeVerificationChecks(value: unknown): JsonObject {
  if (!Array.isArray(value)) {
    return {};
  }
  const checks = value.map((item) => asObject(item));
  const failedChecks = checks.filter((check) => check.passed === false);
  const failedCheckNames = failedChecks
    .map((check) => check.name)
    .filter((name): name is string => typeof name === "string" && name.length > 0);
  return {
    verificationCheckCount: checks.length,
    verificationFailedCount: failedChecks.length,
    ...(failedCheckNames.length > 0 ? {
      verificationFailedCheckNameCount: failedCheckNames.length,
      verificationFailedCheckNamesPreview: previewStringItems(failedCheckNames, 8)
    } : {}),
    verificationChecks: checks.slice(0, 4).map((check) => summarizeVerificationCheck(check))
  };
}

function summarizeVerification(value: unknown): JsonObject | undefined {
  const verification = asObject(value);
  if (Object.keys(verification).length === 0) {
    return undefined;
  }
  const summary: JsonObject = {};
  addBoundedTextField(summary, verification, "status", 80);
  for (const key of ["preview", "screenshot"]) {
    const item = asObject(verification[key]);
    if (Object.keys(item).length > 0) {
      const itemSummary = pickScalars(item, [
        "captureReliable",
        "fallbackRequired",
        "bytes"
      ]);
      addBoundedTextField(itemSummary, item, "provider", 80);
      addBoundedTextField(itemSummary, item, "artifactRef");
      summary[key] = itemSummary;
    }
  }
  return summary;
}

function summarizeBounds(value: unknown): JsonObject | undefined {
  const bounds = asObject(value);
  const summary = pickScalars(bounds, ["left", "top", "width", "height"]);
  return Object.keys(summary).length > 0 ? summary : undefined;
}

function summarizeBudget(value: unknown): JsonObject | undefined {
  const budget = asObject(value);
  const summary = pickScalars(budget, [
    "maxSteps",
    "maxScreenshots",
    "plannedSteps",
    "plannedScreenshots",
    "screenshotAllowed",
    "screenshotRequested"
  ]);
  return Object.keys(summary).length > 0 ? summary : undefined;
}

function summarizeTarget(value: unknown): JsonObject | undefined {
  const target = asObject(value);
  if (Object.keys(target).length === 0) {
    return undefined;
  }
  const summary = pickScalars(target, [
    "confidence",
    "stalenessMs",
    "actionEligible",
    "captureReliable",
    "fallbackRequired"
  ]);
  addBoundedTextFields(summary, target, ["route", "windowState"], 80);
  addBoundedTextField(summary, target, "targetId");
  const bounds = summarizeBounds(target.bounds);
  if (bounds) {
    summary.bounds = bounds;
  }
  return Object.keys(summary).length > 0 ? summary : undefined;
}

function summarizeAction(value: unknown): JsonObject | undefined {
  const action = asObject(value);
  if (Object.keys(action).length === 0) {
    return undefined;
  }
  const summary = pickScalars(action, [
    "amount",
    "captureReliable",
    "fallbackRequired",
    "pointerMoved",
    "pointerClicked",
    "foregroundChanged",
    "restoreRecommended",
    "restoreApplied",
    "boundsChanged",
    "valueLength"
  ]);
  addBoundedTextFields(summary, action, ["type", "provider", "route", "direction"], 80);
  addBoundedTextField(summary, action, "targetId");
  const bounds = summarizeBounds(action.bounds);
  if (bounds) {
    summary.bounds = bounds;
  }
  return Object.keys(summary).length > 0 ? summary : undefined;
}

function summarizeWindow(value: unknown): JsonObject {
  const window = asObject(value);
  const summary = pickScalars(window, [
    "processId",
    "minimized",
    "maximized",
    "visible"
  ]);
  addBoundedTextFields(summary, window, ["processName", "handleHash", "windowState"], 80);
  addTextSummary(summary, window, "title", "title", 120);
  return summary;
}

function summarizeProvider(value: unknown): JsonObject {
  const provider = asObject(value);
  const warnings = stringItems(provider.warnings);
  const summary = pickScalars(provider, ["latencyMs"]);
  addBoundedTextFields(summary, provider, ["provider", "status", "windowsStatus"], 80);
  summary.warningCount = warnings.length;
  if (warnings.length > 0) {
    summary.warningsPreview = previewStringItems(warnings, 4);
  }
  return summary;
}

function summarizeProviderActionHint(value: unknown): JsonObject {
  const hint = asObject(value);
  const summary = pickScalars(hint, ["feasible"]);
  addBoundedTextFields(summary, hint, ["provider", "action", "inputPath"], 80);
  if (typeof hint.inputValue === "string") {
    addBoundedTextField(summary, hint, "inputValue", 80);
  } else if (typeof hint.inputValue === "number" || typeof hint.inputValue === "boolean" || hint.inputValue === null) {
    summary.inputValue = hint.inputValue;
  }
  return summary;
}

function summarizeExecution(value: unknown): JsonObject {
  const execution = asObject(value);
  const argv = stringItems(execution.argv);
  const summary = pickScalars(execution, ["exitCode", "signal", "stdoutBytes", "stderrBytes", "timedOut", "shell"]);
  addBoundedTextField(summary, execution, "cwd");
  if (argv.length > 0) {
    summary.argvCount = argv.length;
    summary.argvPreview = previewStringItems(argv, 4);
  }
  return summary;
}

function summarizePipeline(value: unknown): JsonObject {
  const pipeline = asObject(value);
  const blockedActions = Array.isArray(pipeline.blockedActions) ? pipeline.blockedActions.map((item) => asObject(item)) : [];
  const summary = pickScalars(pipeline, ["dryRun", "execute", "scanned", "actionCount"]);
  addBoundedTextField(summary, pipeline, "mode", 80);
  summary.blockedActionCount = blockedActions.length;
  if (blockedActions.length > 0) {
    summary.blockedActionsPreview = blockedActions.slice(0, 4).map((action) => pickBoundedTextFields(action, ["path", "type", "reason"]));
  }
  if (typeof pipeline.execution === "string") {
    addBoundedTextField(summary, { executionState: pipeline.execution }, "executionState", 80);
  } else if (pipeline.execution && typeof pipeline.execution === "object") {
    const execution = asObject(pipeline.execution);
    addBoundedTextField(summary, { executionState: typeof execution.status === "string" ? execution.status : "present" }, "executionState", 80);
  }
  return summary;
}

function addTextSummary(summary: JsonObject, source: JsonObject, key: string, outputPrefix: string, limit = 160): void {
  if (typeof source[key] !== "string") {
    return;
  }
  const text = source[key];
  summary[`${outputPrefix}Length`] = text.length;
  summary[`${outputPrefix}Preview`] = text.slice(0, limit);
}

function addBoundedTextField(summary: JsonObject, source: JsonObject, key: string, limit = 160): void {
  if (typeof source[key] !== "string") {
    return;
  }
  const text = source[key];
  if (text.length <= limit) {
    summary[key] = text;
    return;
  }
  summary[`${key}Length`] = text.length;
  summary[`${key}Preview`] = text.slice(0, limit);
}

function addBoundedTextFields(summary: JsonObject, source: JsonObject, keys: string[], limit = 160): void {
  for (const key of keys) {
    addBoundedTextField(summary, source, key, limit);
  }
}

function previewStringItems(items: string[], limit: number, itemLimit = 80): string[] {
  return items.slice(0, limit).map((item) => item.slice(0, itemLimit));
}

function addStringListSummary(summary: JsonObject, source: JsonObject, key: string, outputPrefix: string, limit = 8, itemLimit = 80): void {
  addNamedStringListSummary(summary, source, key, `${outputPrefix}Count`, `${outputPrefix}Preview`, limit, itemLimit);
}

function addNamedStringListSummary(summary: JsonObject, source: JsonObject, key: string, countKey: string, previewKey: string, limit = 8, itemLimit = 80): void {
  const items = stringItems(source[key]);
  if (items.length === 0 && !Array.isArray(source[key])) {
    return;
  }
  summary[countKey] = items.length;
  summary[previewKey] = previewStringItems(items, limit, itemLimit);
}

function summarizePatchValue(value: unknown): unknown {
  if (typeof value === "string") {
    return value.length <= 80 ? value : { type: "string", length: value.length, preview: value.slice(0, 80) };
  }
  if (typeof value === "number" || typeof value === "boolean" || value === null) {
    return value;
  }
  return undefined;
}

function summarizePatchList(value: unknown): JsonObject[] {
  if (!Array.isArray(value)) {
    return [];
  }
  return value.map((item) => asObject(item)).flatMap((patch) => {
    const valueSummary = summarizePatchValue(patch.value);
    if (typeof patch.path !== "string" || typeof valueSummary === "undefined") {
      return [];
    }
    const summary: JsonObject = {};
    addBoundedTextField(summary, patch, "path", 80);
    addBoundedTextField(summary, patch, "sourceInputPath", 80);
    if (typeof patch.sourceStepIndex === "number") {
      summary.sourceStepIndex = patch.sourceStepIndex;
    }
    summary.value = valueSummary;
    return [summary];
  });
}

function addPatchListSummary(summary: JsonObject, source: JsonObject, key: string, countKey: string, previewKey: string, limit = 8): void {
  const patches = summarizePatchList(source[key]);
  if (patches.length === 0 && !Array.isArray(source[key])) {
    return;
  }
  summary[countKey] = patches.length;
  summary[previewKey] = patches.slice(0, limit);
}

const nestedSummaryScalarKeys = [
  "actionType",
  "auditId",
  "auditRequired",
  "blockedReason",
  "errorCode",
  "expectedCheckCount",
  "expectedVerificationRequired",
  "failedStepIndex",
  "failedStep",
  "failedTraceId",
  "currentRecoveryPatchAppliedCount",
  "currentRecoveryPatchComplete",
  "currentRecoveryPatchCount",
  "currentRecoveryPatchRejectedCount",
  "currentRecoveryPatchRejectedIndex",
  "currentRecoveryPatchRejectedPath",
  "currentRecoveryPatchRejectedReason",
  "currentRecoveryPatchState",
  "currentRecoveryPatchSourceAuditId",
  "currentRecoveryPatchUnappliedCount",
  "changed",
  "comparison",
  "currentPlanId",
  "expectedPlanId",
  "expectedPlanKnown",
  "expectedPlanRefreshRequired",
  "fieldDiffAvailable",
  "idempotencyKey",
  "idempotencyBindingAffected",
  "innerRecoveryAction",
  "innerRecoveryFailedStep",
  "innerRecoveryState",
  "innerRecoveryNextDiagnosticEvidenceLevel",
  "innerRecoveryNextDiagnosticInputFeasible",
  "innerRecoveryNextDiagnosticInputPath",
  "innerRecoveryNextDiagnosticInputValue",
  "innerRecoveryNextDiagnosticTool",
  "innerRecoveryNextEvidenceLevel",
  "innerRecoveryNextInputFeasible",
  "innerRecoveryNextInputPath",
  "innerRecoveryNextInputValue",
  "innerRecoveryNextPlanRequired",
  "innerRecoveryNextRetryClass",
  "innerRecoveryNextTool",
  "innerRecoveryWorkflowInputFeasible",
  "innerRecoveryWorkflowInputPatchReady",
  "innerRecoveryWorkflowInputPath",
  "innerRecoveryWorkflowInputValue",
  "innerRecoveryReason",
  "innerRecoveryRetryable",
  "innerRecoveryRetryBudgetHint",
  "innerRecoveryRetryDelayMs",
  "innerRecoveryStatus",
  "lastStep",
  "nextDiagnosticEvidenceLevel",
  "nextDiagnosticInputFeasible",
  "nextDiagnosticInputPath",
  "nextDiagnosticInputValue",
  "nextDiagnosticTool",
  "maxScreenshots",
  "maxSteps",
  "nextEvidenceLevel",
  "nextInputFeasible",
  "nextInputPath",
  "nextInputValue",
  "nextPlanRequired",
  "nextRetryClass",
  "nextTool",
  "outcome",
  "plannedScreenshots",
  "plannedSteps",
  "policyLevel",
  "previousPlanId",
  "reason",
  "responseControlExcluded",
  "readyToRun",
  "recommendedAction",
  "required",
  "recoveryPatchAppliedCount",
  "recoveryPatchComplete",
  "recoveryPatchCount",
  "recoveryPatchRejectedCount",
  "recoveryPatchRejectedIndex",
  "recoveryPatchRejectedPath",
  "recoveryPatchRejectedReason",
  "recoveryPatchState",
  "recoveryPatchSourceAuditId",
  "recoveryPatchUnappliedCount",
  "recoveryState",
  "retryable",
  "retryBudgetHint",
  "retryDelayMs",
  "screenshotRequested",
  "serial",
  "sourceAuditId",
  "state",
  "status",
  "submitPlanRequired",
  "stepsRun",
  "stoppedAt",
  "verificationRequired",
  "valueLength",
  "willExecute",
  "willWrite",
  "written",
  "action",
  "level",
  "tool"
];

function summarizeNestedSummaryObject(value: unknown): JsonObject | undefined {
  const source = asObject(value);
  if (Object.keys(source).length === 0) {
    return undefined;
  }
  const summary: JsonObject = {};
  for (const key of nestedSummaryScalarKeys) {
    if (!(key in source)) {
      continue;
    }
    const field = source[key];
    if (typeof field === "string") {
      addBoundedTextField(summary, source, key, 80);
    } else if (typeof field === "number" || typeof field === "boolean" || field === null) {
      summary[key] = field;
    }
  }
  for (const [key, countKey, previewKey] of [
    ["sideEffects", "sideEffectCount", "sideEffectsPreview"],
    ["expectedCheckNames", "expectedCheckNameCount", "expectedCheckNamesPreview"],
    ["failedCheckNames", "failedCheckNameCount", "failedCheckNamesPreview"],
    ["currentRecoveryPatchPaths", "currentRecoveryPatchPathCount", "currentRecoveryPatchPathsPreview"],
    ["innerRecoveryNextDiagnosticProviders", "innerRecoveryNextDiagnosticProviderCount", "innerRecoveryNextDiagnosticProvidersPreview"],
    ["innerRecoveryNextInputPaths", "innerRecoveryNextInputPathCount", "innerRecoveryNextInputPathsPreview"],
    ["innerRecoveryWorkflowInputPaths", "innerRecoveryWorkflowInputPathCount", "innerRecoveryWorkflowInputPathsPreview"],
    ["nextDiagnosticProviders", "nextDiagnosticProviderCount", "nextDiagnosticProvidersPreview"],
    ["nextInputPaths", "nextInputPathCount", "nextInputPathsPreview"],
    ["planInputFields", "planInputFieldCount", "planInputFieldsPreview"],
    ["plannedTools", "plannedToolCount", "plannedToolsPreview"],
    ["profileGateProfiles", "profileGateProfileCount", "profileGateProfilesPreview"],
    ["responseControlArgsExcluded", "responseControlArgExcludedCount", "responseControlArgsExcludedPreview"],
    ["recoveryPatchPaths", "recoveryPatchPathCount", "recoveryPatchPathsPreview"]
  ]) {
    addNamedStringListSummary(summary, source, key, countKey, previewKey);
  }
  addPatchListSummary(
    summary,
    source,
    "innerRecoveryWorkflowInputPatches",
    "innerRecoveryWorkflowInputPatchCount",
    "innerRecoveryWorkflowInputPatchesPreview"
  );
  return Object.keys(summary).length > 0 ? summary : undefined;
}

function summarizeCapabilities(value: unknown): JsonObject | undefined {
  if (!Array.isArray(value)) {
    return undefined;
  }
  const capabilities = value.map((item) => asObject(item));
  return {
    capabilityCount: capabilities.length,
    capabilityPreview: capabilities.slice(0, 8).map((capability) => {
      const summary = pick(capability, ["enabled", "defaultVisible"]);
      addBoundedTextField(summary, capability, "capability", 80);
      addBoundedTextField(summary, capability, "risk", 80);
      return summary;
    })
  };
}

function summarizePolicyProfileGate(value: unknown): JsonObject | undefined {
  const gate = asObject(value);
  if (Object.keys(gate).length === 0) {
    return undefined;
  }
  const summary = pickScalars(gate, [
    "toolCount",
    "enabledHiddenToolCount",
    "acknowledgementWaived",
    "physicalInputFallback",
    "systemExecution",
    "workflowExecution",
    "maaPipeline",
    "excludedExplicitEnvOnlyToolCount",
    "allProfileGateableHiddenTools",
    "allHiddenTools"
  ]);
  addBoundedTextFields(summary, gate, ["profile", "profileGateToolScope"], 80);
  addNamedStringListSummary(summary, gate, "enabledHiddenTools", "enabledHiddenToolCount", "enabledHiddenToolsPreview");
  addNamedStringListSummary(summary, gate, "excludedExplicitEnvOnlyTools", "excludedExplicitEnvOnlyToolCount", "excludedExplicitEnvOnlyToolsPreview");
  return Object.keys(summary).length > 0 ? summary : undefined;
}

function summarizePolicyManifest(value: unknown): JsonObject | undefined {
  const manifest = asObject(value);
  if (Object.keys(manifest).length === 0) {
    return undefined;
  }
  const summary = pickScalars(manifest, [
    "legacyProfileAlias",
    "trustedFullAuto",
    "acknowledgementWaived",
    "publicToolCount",
    "visibleToolCount",
    "hiddenToolCount",
    "enabledOptionalToolCount",
    "responseControlArgsExcludedFromPlanIdentity",
    "auditRequiredToolCount",
    "auditRequiredVisibleToolCount",
    "internalQueryToolCount",
    "explicitEnvOnlyToolCount",
    "envGatedToolCount",
    "agentAutoStart",
    "heavyProvidersStarted",
    "targetBindingRequired",
    "screenshotTargetRequired",
    "clipboardTextOptIn",
    "argvOnlyExec",
    "silentTargetFallbackAllowed",
    "profileGateCount"
  ]);
  addBoundedTextFields(summary, manifest, [
    "automationProfile",
    "profileSource",
    "policyMode",
    "publicSurface",
    "defaultEvidenceLevel",
    "outputBudgetHint",
    "hiddenToolScope",
    "hostTransport"
  ], 80);
  addNamedStringListSummary(summary, manifest, "responseControlArgs", "responseControlArgCount", "responseControlArgsPreview");
  addNamedStringListSummary(summary, manifest, "planIdentityExcludedArgs", "planIdentityExcludedArgCount", "planIdentityExcludedArgsPreview");
  addNamedStringListSummary(summary, manifest, "hiddenTools", "hiddenToolCount", "hiddenToolsPreview");
  addNamedStringListSummary(summary, manifest, "enabledOptionalTools", "enabledOptionalToolCount", "enabledOptionalToolsPreview");
  addNamedStringListSummary(summary, manifest, "defaultClosedLoopTools", "defaultClosedLoopToolCount", "defaultClosedLoopToolsPreview");
  addNamedStringListSummary(summary, manifest, "workflowTools", "workflowToolCount", "workflowToolsPreview");
  addNamedStringListSummary(summary, manifest, "auditRequiredTools", "auditRequiredToolCount", "auditRequiredToolsPreview");
  addNamedStringListSummary(summary, manifest, "auditRequiredVisibleTools", "auditRequiredVisibleToolCount", "auditRequiredVisibleToolsPreview");
  addNamedStringListSummary(summary, manifest, "internalQueryTools", "internalQueryToolCount", "internalQueryToolsPreview");
  addNamedStringListSummary(summary, manifest, "explicitEnvOnlyTools", "explicitEnvOnlyToolCount", "explicitEnvOnlyToolsPreview");
  addNamedStringListSummary(summary, manifest, "envGatedTools", "envGatedToolCount", "envGatedToolsPreview");

  const currentProfileGate = summarizePolicyProfileGate(manifest.currentProfileGate);
  if (currentProfileGate) {
    summary.currentProfileGate = currentProfileGate;
  }
  if (Array.isArray(manifest.profileGates)) {
    const profileGates = manifest.profileGates.map((item) => asObject(item));
    summary.profileGateCount = profileGates.length;
    summary.profileGatesPreview = profileGates.slice(0, 5).map((item) => summarizePolicyProfileGate(item) ?? {});
  }
  return Object.keys(summary).length > 0 ? summary : undefined;
}

function summarizeAuditRecord(value: unknown): JsonObject {
  const record = asObject(value);
  const summary = pickScalars(record, [
    "planAccepted",
    "stepsRun",
    "stoppedAt",
    "reasonLength",
    "exitCode",
    "timedOut",
    "stdoutBytes",
    "stderrBytes",
    "shell"
  ]);
  addBoundedTextFields(summary, record, [
    "auditId",
    "createdAt",
    "action",
    "capability",
    "profile",
    "outcome",
    "planId",
    "expectedPlanId",
    "idempotencyKey",
    "sourceAuditId",
    "recoveryPatchSourceAuditId",
    "auditReason",
    "errorCode",
    "reasonPreview"
  ], 80);
  if ("summary" in record) {
    summary.summaryIncluded = true;
  }
  return summary;
}

function summarizeAuditRecords(value: unknown): JsonObject | undefined {
  if (!Array.isArray(value)) {
    return undefined;
  }
  return {
    auditRecordCount: value.length,
    auditRecordsPreview: value.slice(0, 5).map((record) => summarizeAuditRecord(record))
  };
}

function summarizeFailedStep(step: JsonObject): JsonObject {
  const summary = pickScalars(step, ["index"]);
  addBoundedTextField(summary, step, "tool", 80);
  addBoundedTextField(summary, step, "errorCode", 80);
  return summary;
}

function summarizeSteps(source: JsonObject, stepResults: unknown, plannedStepResults: unknown): JsonObject | undefined {
  const steps = Array.isArray(stepResults) ? stepResults.map((item) => asObject(item)) : [];
  const planned = Array.isArray(plannedStepResults) ? plannedStepResults.map((item) => asObject(item)) : [];
  const planSummary = asObject(source.planSummary);
  const executionSummary = asObject(source.executionSummary);
  const plannedTools = planned.length > 0
    ? planned.map((step) => step.tool).filter((tool): tool is string => typeof tool === "string")
    : Array.isArray(planSummary.plannedTools)
      ? planSummary.plannedTools.filter((tool): tool is string => typeof tool === "string")
      : [];
  const runTools = steps.length > 0
    ? steps.map((step) => step.tool).filter((tool): tool is string => typeof tool === "string")
    : typeof executionSummary.lastStep === "string" && typeof executionSummary.stepsRun === "number" && executionSummary.stepsRun > 0
      ? [executionSummary.lastStep]
      : [];
  const plannedCount = planned.length > 0
    ? planned.length
    : plannedTools.length > 0
      ? plannedTools.length
      : typeof source.plannedSteps === "number"
        ? source.plannedSteps
        : typeof executionSummary.plannedSteps === "number"
          ? executionSummary.plannedSteps
          : 0;
  const runCount = steps.length > 0
    ? steps.length
    : typeof executionSummary.stepsRun === "number"
      ? executionSummary.stepsRun
      : 0;
  if (runCount === 0 && plannedCount === 0) {
    return undefined;
  }
  const failedSteps = steps.filter((step) => step.ok === false);
  const fallbackFailedStep = failedSteps.length === 0 && typeof executionSummary.failedStep === "string"
    ? [{ tool: executionSummary.failedStep, errorCode: executionSummary.errorCode }]
    : [];
  const lastStep = steps.length > 0 ? asObject(steps[steps.length - 1]) : {};
  const lastTool = typeof lastStep.tool === "string"
    ? lastStep.tool
    : typeof executionSummary.lastStep === "string"
      ? executionSummary.lastStep
      : undefined;
  const summary: JsonObject = {
    plannedCount,
    runCount,
    failedCount: failedSteps.length > 0 ? failedSteps.length : fallbackFailedStep.length,
    plannedTools: previewStringItems(plannedTools, 8),
    runTools: previewStringItems(runTools, 8)
  };
  if (typeof lastTool === "string") {
    addBoundedTextField(summary, { lastTool }, "lastTool", 80);
  }
  if (failedSteps.length > 0) {
    summary.failedSteps = failedSteps.slice(0, 4).map((step) => summarizeFailedStep(step));
  } else if (fallbackFailedStep.length > 0) {
    summary.failedSteps = fallbackFailedStep.map((step) => summarizeFailedStep(step));
  }
  return {
    ...summary
  };
}

function summarizeData(data: JsonObject | undefined): JsonObject {
  if (!data) {
    return {};
  }
  const summary = pickScalars(data, [
    "ttlMs",
    "expiresAt",
    "count",
    "confidence",
    "actionEligible",
    "bytes",
    "captureReliable",
    "fallbackRequired",
    "dryRun",
    "planAccepted",
    "replay",
    "stoppedAt",
    "plannedSteps",
    "plannedScreenshots",
    "providerAvailableCount",
    "providerDisabledCount",
    "providerIssueCount",
    "providerUnavailableCount",
    "providerWarningCount",
    "currentRecoveryPatchAppliedCount",
    "currentRecoveryPatchComplete",
    "currentRecoveryPatchCount",
    "currentRecoveryPatchRejectedCount",
    "currentRecoveryPatchRejectedIndex",
    "currentRecoveryPatchUnappliedCount",
    "recoveryPatchAppliedCount",
    "recoveryPatchComplete",
    "recoveryPatchCount",
    "recoveryPatchRejectedCount",
    "recoveryPatchRejectedIndex",
    "recoveryPatchUnappliedCount",
    "requestedProviderCount",
    "failedStepIndex",
    "stepsRun",
    "auditRequired",
    "unknownRequestedProviderCount",
    "auditDirPresent",
    "limit",
    "maxScan",
    "includeSummary",
    "scannedCount",
    "invalidRecordCount",
    "unreadableRecordCount",
    "auditRecordCount",
  ]);
  addBoundedTextFields(summary, data, ["name", "version", "limitedTo", "route", "windowState", "captureMethod", "actionPreflight", "verificationStatus", "stepTool", "latestCreatedAt", "oldestCreatedAt"], 80);
  addBoundedTextFields(summary, data, ["currentRecoveryPatchRejectedPath", "currentRecoveryPatchRejectedReason", "currentRecoveryPatchState", "currentRecoveryPatchSourceAuditId", "recoveryPatchRejectedPath", "recoveryPatchRejectedReason", "recoveryPatchState", "recoveryPatchSourceAuditId"], 80);
  addBoundedTextFields(summary, data, ["sessionId", "artifactRef", "planId", "previousPlanId", "expectedPlanId", "idempotencyKey", "auditId", "sourceAuditId", "targetId"]);
  addTextSummary(summary, data, "goal", "goal");
  addStringListSummary(summary, data, "tools", "tools");
  addStringListSummary(summary, data, "defaultTools", "defaultTools");
  addStringListSummary(summary, data, "visibleTools", "visibleTools");
  addStringListSummary(summary, data, "hiddenTools", "hiddenTools");
  addNamedStringListSummary(summary, data, "issueProviders", "issueProviderCount", "issueProvidersPreview");
  addNamedStringListSummary(summary, data, "unknownRequestedProviders", "unknownRequestedProviderCount", "unknownRequestedProvidersPreview");
  addNamedStringListSummary(summary, data, "currentRecoveryPatchPaths", "currentRecoveryPatchPathCount", "currentRecoveryPatchPathsPreview");
  addNamedStringListSummary(summary, data, "recoveryPatchPaths", "recoveryPatchPathCount", "recoveryPatchPathsPreview");
  if (Array.isArray(data.providerActionHints)) {
    summary.providerActionHintCount = data.providerActionHints.length;
    summary.providerActionHintsPreview = data.providerActionHints.slice(0, 4).map((item) => summarizeProviderActionHint(item));
  }
  const bounds = summarizeBounds(data.bounds);
  if (bounds) {
    summary.bounds = bounds;
  }
  const budget = summarizeBudget(data.budget);
  if (budget) {
    summary.budget = budget;
  }
  const planSummary = summarizeNestedSummaryObject(data.planSummary);
  if (planSummary) {
    summary.planSummary = planSummary;
  }
  const planDiff = summarizeNestedSummaryObject(data.planDiff);
  if (planDiff) {
    summary.planDiff = planDiff;
  }
  const auditSummary = summarizeNestedSummaryObject(data.auditSummary);
  if (auditSummary) {
    summary.auditSummary = auditSummary;
  }
  const recoverySummary = summarizeNestedSummaryObject(data.recoverySummary);
  if (recoverySummary) {
    summary.recoverySummary = recoverySummary;
  }
  const executionSummary = summarizeNestedSummaryObject(data.executionSummary);
  if (executionSummary) {
    summary.executionSummary = executionSummary;
  }
  const policyClassification = summarizeNestedSummaryObject(data.policyClassification);
  if (policyClassification) {
    summary.policyClassification = policyClassification;
  }
  const policyManifest = summarizePolicyManifest(data.policyManifest);
  if (policyManifest) {
    summary.policyManifest = policyManifest;
  }
  const auditRecords = summarizeAuditRecords(data.auditRecords);
  if (auditRecords) {
    Object.assign(summary, auditRecords);
  }
  addNamedStringListSummary(summary, data, "sideEffects", "sideEffectCount", "sideEffectsPreview");
  const capabilitySummary = summarizeCapabilities(data.capabilities);
  if (capabilitySummary) {
    Object.assign(summary, capabilitySummary);
  }
  if (Array.isArray(data.windows)) {
    summary.windowCount = data.windows.length;
    summary.windowsPreview = data.windows.slice(0, 5).map((item) => summarizeWindow(item));
  }
  if (Array.isArray(data.providers)) {
    summary.providerCount = data.providers.length;
    summary.providersPreview = data.providers.slice(0, 4).map((item) => summarizeProvider(item));
  }
  const targetSummary = summarizeTarget(data.resolvedTarget);
  if (targetSummary) {
    summary.targetSummary = targetSummary;
  }
  const actionSummary = summarizeAction(data.actionResult);
  if (actionSummary) {
    summary.actionSummary = actionSummary;
  }
  const stepSummary = summarizeSteps(data, data.stepResults, data.plannedStepResults);
  if (stepSummary) {
    summary.stepSummary = stepSummary;
  }
  const verification = summarizeVerification(data.verification);
  if (verification) {
    summary.verification = verification;
  }
  Object.assign(summary, summarizeVerificationChecks(data.verificationChecks));
  if (data.execution && typeof data.execution === "object") {
    summary.execution = summarizeExecution(data.execution);
  }
  if (data.clipboard && typeof data.clipboard === "object") {
    const clipboard = asObject(data.clipboard);
    summary.clipboard = {
      ...pickScalars(clipboard, ["length"]),
      ...pickBoundedTextFields(clipboard, ["type"], 80)
    };
  }
  if (data.active && typeof data.active === "object") {
    summary.active = summarizeWindow(data.active);
  }
  if (data.pipeline && typeof data.pipeline === "object") {
    summary.pipeline = summarizePipeline(data.pipeline);
  }
  return summary;
}

function summarizeEvidence(evidence: JsonObject): JsonObject {
  const summary = pickScalars(evidence, [
    "trustedFullAuto",
    "defaultVisible",
    "explicitEnvOnly",
    "profileGateable",
    "profileGateProfiles",
    "captureReliable",
    "fallbackRequired",
    "dryRun",
    "planAccepted",
    "replay",
    "plannedSteps",
    "plannedScreenshots",
    "currentRecoveryPatchAppliedCount",
    "currentRecoveryPatchComplete",
    "currentRecoveryPatchCount",
    "currentRecoveryPatchRejectedCount",
    "currentRecoveryPatchRejectedIndex",
    "currentRecoveryPatchUnappliedCount",
    "recoveryPatchAppliedCount",
    "recoveryPatchComplete",
    "recoveryPatchCount",
    "recoveryPatchRejectedCount",
    "recoveryPatchRejectedIndex",
    "recoveryPatchUnappliedCount",
    "failedStepIndex",
    "stepsRun",
    "auditRequired",
    "stoppedAt",
    "actionEligible",
    "serial",
    "maxSteps",
    "argvOnly",
    "shell",
    "noElevationPerformed",
    "brokerRequired",
    "endpointConfigured",
    "rawHandleRedacted",
    "rawHandlesRedacted",
    "pointerMoved",
    "pointerClicked",
    "foregroundChanged",
    "restoreRecommended",
    "restoreApplied",
    "boundsChanged",
    "alreadyForeground",
    "keyboardInput",
    "textLength",
    "minIntervalMs",
    "elapsedMs",
    "auditDirPresent",
    "limit",
    "maxScan",
    "includeSummary",
    "scannedCount",
    "invalidRecordCount",
    "unreadableRecordCount",
    "auditRecordCount"
  ]);
  if (typeof summary.minIntervalMs === "number" && typeof summary.elapsedMs === "number") {
    summary.retryAfterMs = Math.max(0, summary.minIntervalMs - summary.elapsedMs);
  }
  addBoundedTextFields(summary, evidence, [
    "automationProfile",
    "policy",
    "enableEnv",
    "captureMethod",
    "windowState",
    "mode",
    "route",
    "direction",
    "actionPreflight",
    "verificationStatus",
    "failedTraceId",
    "provider",
    "stepTool",
    "windowsStatus",
    "windowsStatusReason"
  ], 80);
  addNamedStringListSummary(summary, evidence, "profileGateProfiles", "profileGateProfileCount", "profileGateProfilesPreview");
  addBoundedTextFields(summary, evidence, ["currentRecoveryPatchRejectedPath", "currentRecoveryPatchRejectedReason", "currentRecoveryPatchState", "currentRecoveryPatchSourceAuditId", "recoveryPatchRejectedPath", "recoveryPatchRejectedReason", "recoveryPatchState", "recoveryPatchSourceAuditId"], 80);
  addBoundedTextField(summary, evidence, "requiredImpact", 80);
  if (typeof evidence.auditPath === "string" && evidence.auditPath.length > 0) {
    summary.auditPathPresent = true;
  }
  addBoundedTextFields(summary, evidence, ["artifactRef", "planId", "previousPlanId", "expectedPlanId", "idempotencyKey", "auditId", "sourceAuditId", "targetId"]);
  addTextSummary(summary, evidence, "reason", "reason");
  addStringListSummary(summary, evidence, "requiredImpact", "requiredImpact");
  addStringListSummary(summary, evidence, "requiredProfiles", "requiredProfiles");
  addStringListSummary(summary, evidence, "expectedImpact", "expectedImpact");
  addNamedStringListSummary(summary, evidence, "currentRecoveryPatchPaths", "currentRecoveryPatchPathCount", "currentRecoveryPatchPathsPreview");
  addNamedStringListSummary(summary, evidence, "recoveryPatchPaths", "recoveryPatchPathCount", "recoveryPatchPathsPreview");
  if (Array.isArray(evidence.blockedActions)) {
    const blockedActions = evidence.blockedActions.map((item) => asObject(item));
    summary.blockedActionCount = blockedActions.length;
    summary.blockedActionsPreview = blockedActions.slice(0, 4).map((action) => pickBoundedTextFields(action, ["path", "type", "reason"]));
  }
  const budget = summarizeBudget(evidence.budget);
  if (budget) {
    summary.budget = budget;
  }
  const planSummary = summarizeNestedSummaryObject(evidence.planSummary);
  if (planSummary) {
    summary.planSummary = planSummary;
  }
  const planDiff = summarizeNestedSummaryObject(evidence.planDiff);
  if (planDiff) {
    summary.planDiff = planDiff;
  }
  const auditSummary = summarizeNestedSummaryObject(evidence.auditSummary);
  if (auditSummary) {
    summary.auditSummary = auditSummary;
  }
  const recoverySummary = summarizeNestedSummaryObject(evidence.recoverySummary);
  if (recoverySummary) {
    summary.recoverySummary = recoverySummary;
  }
  const executionSummary = summarizeNestedSummaryObject(evidence.executionSummary);
  if (executionSummary) {
    summary.executionSummary = executionSummary;
  }
  const policyClassification = summarizeNestedSummaryObject(evidence.policyClassification);
  if (policyClassification) {
    summary.policyClassification = policyClassification;
  }
  addNamedStringListSummary(summary, evidence, "sideEffects", "sideEffectCount", "sideEffectsPreview");
  addNamedStringListSummary(summary, evidence, "requested", "requestedProviderCount", "requestedProvidersPreview");
  for (const key of ["query", "providerEvidence"]) {
    const shape = summarizeObjectShape(evidence[key]);
    if (shape) {
      summary[`${key}Summary`] = shape;
    }
  }
  for (const key of ["guardBounds", "bounds"]) {
    const bounds = summarizeBounds(evidence[key]);
    if (bounds) {
      summary[key] = bounds;
    }
  }
  const targetSummary = summarizeTarget(evidence.resolvedTarget);
  if (targetSummary) {
    summary.targetSummary = targetSummary;
  }
  const actionSummary = summarizeAction(evidence.actionResult);
  if (actionSummary) {
    summary.actionSummary = actionSummary;
  }
  const stepSummary = summarizeSteps(evidence, evidence.stepResults, evidence.plannedStepResults);
  if (stepSummary) {
    summary.stepSummary = stepSummary;
  }
  Object.assign(summary, summarizeVerificationChecks(evidence.verificationChecks));
  return summary;
}

function summarizeError(error: ToolError | undefined): ToolError | JsonObject | undefined {
  if (!error) {
    return undefined;
  }
  const summary = pick(error as unknown as JsonObject, ["code", "recoverable"]);
  addBoundedTextFields(summary, error as unknown as JsonObject, ["capability", "provider"], 80);
  addBoundedTextField(summary, error as unknown as JsonObject, "message", 160);
  addBoundedTextField(summary, error as unknown as JsonObject, "nextAction", 160);
  return summary;
}

export function normalizeEvidenceLevel(value: unknown): EvidenceLevel {
  return value === "standard" || value === "debug" ? value : "summary";
}

function normalizeMaxOutputTokens(value: unknown): number | undefined {
  if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) {
    return undefined;
  }
  return Math.floor(value);
}

function jsonBytes(value: unknown): number {
  if (typeof value === "undefined") {
    return 0;
  }
  const json = JSON.stringify(value);
  return typeof json === "string" ? Buffer.byteLength(json, "utf8") : 0;
}

function outputBudgetRecommendation(level: EvidenceLevel, estimatedTokens: number, requestedMaxTokens: number | undefined): {
  status: "within-budget" | "over-budget" | "not-requested";
  recommendedEvidenceLevel: EvidenceLevel;
  canReduceEvidenceLevel: boolean;
  minimumEvidenceLevelReached: boolean;
} {
  if (typeof requestedMaxTokens !== "number") {
    return { status: "not-requested", recommendedEvidenceLevel: level, canReduceEvidenceLevel: false, minimumEvidenceLevelReached: false };
  }
  if (estimatedTokens <= requestedMaxTokens) {
    return { status: "within-budget", recommendedEvidenceLevel: level, canReduceEvidenceLevel: false, minimumEvidenceLevelReached: false };
  }
  const recommendedEvidenceLevel = level === "debug" ? "standard" : "summary";
  return {
    status: "over-budget",
    recommendedEvidenceLevel,
    canReduceEvidenceLevel: recommendedEvidenceLevel !== level,
    minimumEvidenceLevelReached: recommendedEvidenceLevel === level && level === "summary"
  };
}

function withOutputBudget<TData extends JsonObject>(result: ToolResult<TData>, level: EvidenceLevel, requestedMaxTokens?: number): ToolResult<TData> {
  const { outputBudget: _outputBudget, ...payload } = result;
  const payloadBytes = jsonBytes(payload);
  const estimatedTokens = Math.ceil(payloadBytes / 4);
  const recommendation = outputBudgetRecommendation(level, estimatedTokens, requestedMaxTokens);
  return {
    ...result,
    outputBudget: {
      evidenceLevel: level,
      payloadBytes,
      estimatedTokens,
      estimateMethod: "utf8-json-bytes-div-4",
      dataIncluded: typeof result.data !== "undefined",
      summaryBytes: jsonBytes(result.summary),
      evidenceBytes: jsonBytes(result.evidence),
      dataBytes: jsonBytes(result.data),
      errorBytes: jsonBytes(result.error),
      warningBytes: jsonBytes(result.warnings),
      warningCount: result.warningCount ?? result.warnings.length,
      ...(typeof requestedMaxTokens === "number" ? { requestedMaxTokens } : {}),
      ...recommendation
    }
  };
}

export function applyEvidenceLevel<TData extends JsonObject>(result: ToolResult<TData>, level: EvidenceLevel, maxOutputTokens?: number): ToolResult<TData> {
  const requestedMaxTokens = normalizeMaxOutputTokens(maxOutputTokens);
  if (level === "debug") {
    return withOutputBudget({
      ...result,
      evidenceLevel: level,
      summary: result.summary ?? summarizeData(result.data)
    }, level, requestedMaxTokens);
  }

  const summary = result.summary ?? summarizeData(result.data);
  const warnings = level === "standard" ? result.warnings : previewStringItems(stringItems(result.warnings), 4);
  return withOutputBudget({
    ...result,
    evidenceLevel: level,
    warningCount: result.warnings.length,
    warnings,
    summary,
    evidence: level === "standard" ? result.evidence : summarizeEvidence(result.evidence),
    data: level === "standard" ? result.data : undefined,
    error: level === "standard" ? result.error : summarizeError(result.error) as ToolError | undefined
  }, level, requestedMaxTokens);
}

export function success<TData extends JsonObject>(
  tool: Pick<ToolDefinition, "capability" | "provider">,
  startedAt: number,
  data: TData,
  options: {
    traceId?: string;
    stalenessMs?: number | null;
    warnings?: string[];
    evidence?: JsonObject;
    provider?: string;
  } = {}
): ToolResult<TData> {
  return {
    ok: true,
    capability: tool.capability,
    provider: options.provider ?? tool.provider,
    durationMs: nowMs() - startedAt,
    traceId: options.traceId ?? traceId(),
    stalenessMs: options.stalenessMs ?? null,
    warnings: options.warnings ?? [],
    evidence: options.evidence ?? {},
    data
  };
}

export function failure(
  tool: Pick<ToolDefinition, "capability" | "provider">,
  startedAt: number,
  code: ToolErrorCode,
  message: string,
  nextAction: string,
  options: {
    traceId?: string;
    recoverable?: boolean;
    warnings?: string[];
    evidence?: JsonObject;
    provider?: string;
  } = {}
): ToolResult {
  const provider = options.provider ?? tool.provider;
  return {
    ok: false,
    capability: tool.capability,
    provider,
    durationMs: nowMs() - startedAt,
    traceId: options.traceId ?? traceId(),
    stalenessMs: null,
    warnings: options.warnings ?? [],
    evidence: options.evidence ?? {},
    error: {
      code,
      message,
      capability: tool.capability,
      provider,
      recoverable: options.recoverable ?? true,
      nextAction
    }
  };
}
