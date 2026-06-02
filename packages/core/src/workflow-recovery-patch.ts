import type { JsonObject, ToolResult } from "./types.js";

export type WorkflowRecoveryPatch = {
  path: string;
  stepIndex: number;
  inputPath: string;
  segments: string[];
  value: string | number | boolean | null;
};

const workflowInnerRecoveryScalarFields: Array<[string, string]> = [
  ["status", "innerRecoveryStatus"],
  ["action", "innerRecoveryAction"],
  ["recoveryState", "innerRecoveryState"],
  ["nextTool", "innerRecoveryNextTool"],
  ["nextEvidenceLevel", "innerRecoveryNextEvidenceLevel"],
  ["retryable", "innerRecoveryRetryable"],
  ["reason", "innerRecoveryReason"],
  ["nextPlanRequired", "innerRecoveryNextPlanRequired"],
  ["nextInputPath", "innerRecoveryNextInputPath"],
  ["nextInputValue", "innerRecoveryNextInputValue"],
  ["nextInputFeasible", "innerRecoveryNextInputFeasible"],
  ["nextRetryClass", "innerRecoveryNextRetryClass"],
  ["retryDelayMs", "innerRecoveryRetryDelayMs"],
  ["retryBudgetHint", "innerRecoveryRetryBudgetHint"],
  ["nextDiagnosticTool", "innerRecoveryNextDiagnosticTool"],
  ["nextDiagnosticEvidenceLevel", "innerRecoveryNextDiagnosticEvidenceLevel"],
  ["nextDiagnosticInputPath", "innerRecoveryNextDiagnosticInputPath"],
  ["nextDiagnosticInputValue", "innerRecoveryNextDiagnosticInputValue"],
  ["nextDiagnosticInputFeasible", "innerRecoveryNextDiagnosticInputFeasible"],
  ["failedStep", "innerRecoveryFailedStep"]
];

function asObject(value: unknown): JsonObject {
  return value && typeof value === "object" && !Array.isArray(value) ? value as JsonObject : {};
}

function asString(value: unknown, fallback = ""): string {
  return typeof value === "string" ? value : fallback;
}

function asStringArray(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : [];
}

export function workflowInputPath(stepIndex: number, inputPath: string): string {
  return `steps.${stepIndex}.arguments.${inputPath}`;
}

export function isWorkflowArgumentInputPath(inputPath: string): boolean {
  if (
    inputPath.startsWith("env.")
    || inputPath.startsWith("external.")
    || inputPath === "automationProfile"
    || inputPath === "providers"
    || /^[A-Z0-9_]+$/.test(inputPath)
  ) {
    return false;
  }
  return inputPath.length > 0;
}

export function isRecoveryPatchValue(value: unknown): value is string | number | boolean | null {
  return typeof value === "string" || typeof value === "number" || typeof value === "boolean" || value === null;
}

function cloneJsonValue(value: unknown): unknown {
  if (Array.isArray(value)) {
    return value.map((item) => cloneJsonValue(item));
  }
  if (value && typeof value === "object") {
    return Object.fromEntries(Object.entries(value as JsonObject).map(([key, item]) => [key, cloneJsonValue(item)]));
  }
  return value;
}

export function workflowRecoveryInputPatch(stepIndex: number, inputPath: string, value: unknown, feasible: unknown): JsonObject | null {
  if (feasible !== true || !isWorkflowArgumentInputPath(inputPath) || !isRecoveryPatchValue(value)) {
    return null;
  }
  return {
    path: workflowInputPath(stepIndex, inputPath),
    value,
    sourceStepIndex: stepIndex,
    sourceInputPath: inputPath
  };
}

export function workflowRecoveryPatchError(reason: string, path: string | null, index: number | null): JsonObject {
  return { reason, path, index };
}

export function parseWorkflowRecoveryPatches(value: unknown, stepCount: number): { patches: WorkflowRecoveryPatch[]; requestedCount: number; error?: JsonObject } {
  if (typeof value === "undefined") {
    return { patches: [], requestedCount: 0 };
  }
  if (!Array.isArray(value)) {
    return { patches: [], requestedCount: 1, error: workflowRecoveryPatchError("invalidRecoveryPatches", null, null) };
  }
  if (value.length > 8) {
    return { patches: [], requestedCount: value.length, error: workflowRecoveryPatchError("tooManyRecoveryPatches", null, null) };
  }
  const patches: WorkflowRecoveryPatch[] = [];
  const seenPaths = new Set<string>();
  for (let index = 0; index < value.length; index += 1) {
    const item = asObject(value[index]);
    const path = asString(item.path);
    if (path.length === 0) {
      return { patches, requestedCount: value.length, error: workflowRecoveryPatchError("missingRecoveryPatchPath", null, index) };
    }
    if (!Object.prototype.hasOwnProperty.call(item, "value") || !isRecoveryPatchValue(item.value)) {
      return { patches, requestedCount: value.length, error: workflowRecoveryPatchError("invalidRecoveryPatchValue", path, index) };
    }
    const match = /^steps\.(\d+)\.arguments\.(.+)$/.exec(path);
    if (!match) {
      return { patches, requestedCount: value.length, error: workflowRecoveryPatchError("unsupportedRecoveryPatchPath", path, index) };
    }
    const stepIndex = Number(match[1]);
    if (!Number.isInteger(stepIndex) || stepIndex < 0 || stepIndex >= stepCount) {
      return { patches, requestedCount: value.length, error: workflowRecoveryPatchError("recoveryPatchStepOutOfRange", path, index) };
    }
    const inputPath = match[2] ?? "";
    if (!isWorkflowArgumentInputPath(inputPath)) {
      return { patches, requestedCount: value.length, error: workflowRecoveryPatchError("unsupportedRecoveryPatchInputPath", path, index) };
    }
    const segments = inputPath.split(".");
    if (segments.some((segment) => segment.length === 0 || segment === "__proto__" || segment === "prototype" || segment === "constructor")) {
      return { patches, requestedCount: value.length, error: workflowRecoveryPatchError("unsafeRecoveryPatchPath", path, index) };
    }
    if (seenPaths.has(path)) {
      return { patches, requestedCount: value.length, error: workflowRecoveryPatchError("duplicateRecoveryPatchPath", path, index) };
    }
    seenPaths.add(path);
    patches.push({ path, stepIndex, inputPath, segments, value: item.value });
  }
  return { patches, requestedCount: value.length };
}

export function applyWorkflowRecoveryPatches(steps: unknown[], patches: WorkflowRecoveryPatch[]): unknown[] {
  if (patches.length === 0) {
    return steps;
  }
  const patched = cloneJsonValue(steps) as unknown[];
  for (const patch of patches) {
    if (!patched[patch.stepIndex] || typeof patched[patch.stepIndex] !== "object" || Array.isArray(patched[patch.stepIndex])) {
      patched[patch.stepIndex] = {};
    }
    const step = patched[patch.stepIndex] as JsonObject;
    if (!step.arguments || typeof step.arguments !== "object" || Array.isArray(step.arguments)) {
      step.arguments = {};
    }
    let target = step.arguments as JsonObject;
    for (const segment of patch.segments.slice(0, -1)) {
      if (!target[segment] || typeof target[segment] !== "object" || Array.isArray(target[segment])) {
        target[segment] = {};
      }
      target = target[segment] as JsonObject;
    }
    target[patch.segments[patch.segments.length - 1] ?? ""] = patch.value;
  }
  return patched;
}

export function workflowRecoveryPatchSummary(patches: WorkflowRecoveryPatch[], requestedCount: number, error?: JsonObject): JsonObject {
  if (requestedCount === 0 && patches.length === 0 && !error) {
    return {};
  }
  const recoveryPatchState = !error && patches.length === requestedCount
    ? "complete"
    : patches.length > 0
      ? "partial"
      : "rejected";
  return {
    recoveryPatchState,
    recoveryPatchCount: requestedCount,
    recoveryPatchAppliedCount: patches.length,
    recoveryPatchUnappliedCount: Math.max(0, requestedCount - patches.length),
    recoveryPatchRejectedCount: error ? 1 : 0,
    recoveryPatchComplete: !error && requestedCount > 0 && patches.length === requestedCount,
    ...(patches.length > 0 ? { recoveryPatchPaths: patches.map((patch) => patch.path) } : {}),
    ...(error ? {
      recoveryPatchRejectedReason: asString(error.reason),
      recoveryPatchRejectedPath: asString(error.path),
      recoveryPatchRejectedIndex: typeof error.index === "number" ? error.index : null
    } : {})
  };
}

export function workflowRecoveryPatchProvenance(args: JsonObject, hasRecoveryPatches: boolean): JsonObject {
  if (!hasRecoveryPatches) {
    return {};
  }
  const sourceAuditId = asString(args.recoveryPatchSourceAuditId);
  return sourceAuditId.length > 0 ? { recoveryPatchSourceAuditId: sourceAuditId } : {};
}

export function storedWorkflowRecoveryPatchEvidence(data: JsonObject): JsonObject {
  const patchPaths = asStringArray(data.recoveryPatchPaths).slice(0, 8);
  const evidence: JsonObject = {};
  for (const key of [
    "recoveryPatchCount",
    "recoveryPatchAppliedCount",
    "recoveryPatchUnappliedCount",
    "recoveryPatchComplete",
    "recoveryPatchRejectedCount",
    "recoveryPatchRejectedIndex"
  ]) {
    if (typeof data[key] === "number" || typeof data[key] === "boolean") {
      evidence[key] = data[key];
    }
  }
  for (const key of [
    "recoveryPatchRejectedPath",
    "recoveryPatchRejectedReason",
    "recoveryPatchState",
    "recoveryPatchSourceAuditId"
  ]) {
    if (typeof data[key] === "string") {
      evidence[key] = data[key];
    }
  }
  if (patchPaths.length > 0) {
    evidence.recoveryPatchPaths = patchPaths;
  }
  return evidence;
}

export function currentWorkflowRecoveryPatchEvidence(summary: JsonObject): JsonObject {
  const evidence: JsonObject = {};
  for (const [sourceKey, targetKey] of [
    ["recoveryPatchCount", "currentRecoveryPatchCount"],
    ["recoveryPatchAppliedCount", "currentRecoveryPatchAppliedCount"],
    ["recoveryPatchUnappliedCount", "currentRecoveryPatchUnappliedCount"],
    ["recoveryPatchComplete", "currentRecoveryPatchComplete"],
    ["recoveryPatchRejectedCount", "currentRecoveryPatchRejectedCount"],
    ["recoveryPatchRejectedIndex", "currentRecoveryPatchRejectedIndex"]
  ]) {
    if (typeof summary[sourceKey] === "number" || typeof summary[sourceKey] === "boolean") {
      evidence[targetKey] = summary[sourceKey];
    }
  }
  for (const [sourceKey, targetKey] of [
    ["recoveryPatchRejectedPath", "currentRecoveryPatchRejectedPath"],
    ["recoveryPatchRejectedReason", "currentRecoveryPatchRejectedReason"],
    ["recoveryPatchState", "currentRecoveryPatchState"],
    ["recoveryPatchSourceAuditId", "currentRecoveryPatchSourceAuditId"]
  ]) {
    if (typeof summary[sourceKey] === "string") {
      evidence[targetKey] = summary[sourceKey];
    }
  }
  const patchPaths = asStringArray(summary.recoveryPatchPaths).slice(0, 8);
  if (patchPaths.length > 0) {
    evidence.currentRecoveryPatchPaths = patchPaths;
  }
  return evidence;
}

export function workflowInnerRecoveryHints(result: ToolResult, stepIndex: number): JsonObject {
  const inner = asObject(result.evidence.recoverySummary);
  if (Object.keys(inner).length === 0) {
    return {};
  }
  const hints: JsonObject = {};
  for (const [sourceKey, targetKey] of workflowInnerRecoveryScalarFields) {
    if (!(sourceKey in inner)) {
      continue;
    }
    const value = inner[sourceKey];
    if (typeof value === "string" || typeof value === "number" || typeof value === "boolean" || value === null) {
      hints[targetKey] = value;
    }
  }
  const workflowInputPatches: JsonObject[] = [];
  const nextInputPaths = asStringArray(inner.nextInputPaths).slice(0, 8);
  if (nextInputPaths.length > 0) {
    hints.innerRecoveryNextInputPaths = nextInputPaths;
    const workflowInputPaths = nextInputPaths
      .filter((inputPath) => isWorkflowArgumentInputPath(inputPath))
      .map((inputPath) => workflowInputPath(stepIndex, inputPath));
    if (workflowInputPaths.length > 0) {
      hints.innerRecoveryWorkflowInputPaths = workflowInputPaths;
      if (typeof inner.nextInputFeasible === "boolean") {
        hints.innerRecoveryWorkflowInputFeasible = inner.nextInputFeasible;
      }
    }
    if (nextInputPaths.length === 1) {
      const workflowInputPatch = workflowRecoveryInputPatch(stepIndex, nextInputPaths[0] ?? "", inner.nextInputValue, inner.nextInputFeasible);
      if (workflowInputPatch) {
        workflowInputPatches.push(workflowInputPatch);
      }
    }
  }
  const nextInputPath = asString(inner.nextInputPath);
  if (isWorkflowArgumentInputPath(nextInputPath)) {
    hints.innerRecoveryWorkflowInputPath = workflowInputPath(stepIndex, nextInputPath);
    if (typeof inner.nextInputFeasible === "boolean") {
      hints.innerRecoveryWorkflowInputFeasible = inner.nextInputFeasible;
    }
    if (isRecoveryPatchValue(inner.nextInputValue)) {
      hints.innerRecoveryWorkflowInputValue = inner.nextInputValue;
    }
    const workflowInputPatch = workflowRecoveryInputPatch(stepIndex, nextInputPath, inner.nextInputValue, inner.nextInputFeasible);
    if (workflowInputPatch && !workflowInputPatches.some((patch) => patch.path === workflowInputPatch.path)) {
      workflowInputPatches.push(workflowInputPatch);
    }
  }
  if (workflowInputPatches.length > 0) {
    hints.innerRecoveryWorkflowInputPatchReady = true;
    hints.innerRecoveryWorkflowInputPatches = workflowInputPatches.slice(0, 8);
  }
  const nextDiagnosticProviders = asStringArray(inner.nextDiagnosticProviders).slice(0, 4);
  if (nextDiagnosticProviders.length > 0) {
    hints.innerRecoveryNextDiagnosticProviders = nextDiagnosticProviders;
  }
  return hints;
}
