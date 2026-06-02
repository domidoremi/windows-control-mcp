import type { JsonObject, ToolDefinition } from "./types.js";

export type VerificationEvaluation = {
  status: "not-requested" | "passed" | "failed";
  checks: JsonObject[];
  checkCount: number;
  failedCount: number;
  failedCheckNames: string[];
};

export type AutomationRecoveryAction =
  | "none"
  | "adjust-budget"
  | "wait-and-retry"
  | "refresh-plan"
  | "change-idempotency-key"
  | "refine-target"
  | "refine-verification"
  | "inspect-step-results"
  | "submit-plan"
  | "use-replay";

export type AutomationRetryClass =
  | "none"
  | "budget-adjustment"
  | "wait"
  | "plan-refresh"
  | "idempotency-refresh"
  | "input-refinement"
  | "provider-health"
  | "inspect";

function asNumber(value: unknown, fallback: number): number {
  return typeof value === "number" && Number.isFinite(value) ? value : fallback;
}

function asObject(value: unknown): JsonObject {
  return value && typeof value === "object" && !Array.isArray(value) ? value as JsonObject : {};
}

function asString(value: unknown, fallback = ""): string {
  return typeof value === "string" ? value : fallback;
}

export function recoveryNextTool(action: AutomationRecoveryAction): string | null {
  if (action === "none") {
    return null;
  }
  return "automation.step";
}

export function recoveryNextEvidenceLevel(action: AutomationRecoveryAction): "summary" | "standard" {
  return action === "inspect-step-results" ? "standard" : "summary";
}

export function recoveryRetryClass(action: AutomationRecoveryAction): AutomationRetryClass {
  if (action === "adjust-budget") {
    return "budget-adjustment";
  }
  if (action === "wait-and-retry") {
    return "wait";
  }
  if (action === "refresh-plan" || action === "submit-plan") {
    return "plan-refresh";
  }
  if (action === "change-idempotency-key") {
    return "idempotency-refresh";
  }
  if (action === "refine-target" || action === "refine-verification") {
    return "input-refinement";
  }
  if (action === "inspect-step-results") {
    return "inspect";
  }
  return "none";
}

export function automationFailureRetryClass(action: AutomationRecoveryAction, errorCode: string): AutomationRetryClass {
  if (errorCode === "provider_unavailable") {
    return "provider-health";
  }
  return recoveryRetryClass(action);
}

export function retryDelayMsFromEvidence(evidence: JsonObject): number | null {
  const minIntervalMs = asNumber(evidence.minIntervalMs, Number.NaN);
  const elapsedMs = asNumber(evidence.elapsedMs, Number.NaN);
  if (!Number.isFinite(minIntervalMs) || !Number.isFinite(elapsedMs)) {
    return null;
  }
  return Math.max(0, Math.ceil(minIntervalMs - elapsedMs));
}

export function automationRecoveryState(action: AutomationRecoveryAction, options: {
  reason?: string | null;
  nextInputPath?: string | null;
  nextInputFeasible?: boolean;
  nextRetryClass?: AutomationRetryClass;
  retryBudgetHint?: string | null;
}): string {
  if (action === "none") {
    return "not-needed";
  }
  if (action === "submit-plan") {
    return options.nextInputFeasible === false ? "refine-tool-input" : "ready-to-submit";
  }
  if (action === "use-replay") {
    return "use-replay";
  }
  if (action === "change-idempotency-key") {
    return "idempotency-conflict";
  }
  if (action === "refresh-plan" && options.nextInputPath === "expectedPlanId" && options.nextInputFeasible === true) {
    return "refresh-plan-id";
  }
  if (action === "adjust-budget") {
    if (options.nextInputPath === "budget.maxSteps") {
      return "adjust-step-budget";
    }
    if (options.nextInputPath === "budget.maxScreenshots") {
      return "adjust-screenshot-budget";
    }
    return "adjust-budget";
  }
  if (action === "wait-and-retry" && options.retryBudgetHint === "screenshot.throttle") {
    return "wait-for-screenshot-throttle";
  }
  if (options.nextRetryClass === "provider-health") {
    return "provider-health";
  }
  if (action === "refine-target") {
    if (options.reason === "intrusive_fallback_required") {
      return "refine-action-target";
    }
    if (options.reason === "target_not_found" || options.reason === "stale_target") {
      return "refine-target-input";
    }
    return "refine-target";
  }
  if (action === "refine-verification") {
    return "refine-verification-input";
  }
  if (action === "inspect-step-results") {
    return "inspect-step-results";
  }
  if (action === "refresh-plan") {
    return "refresh-plan";
  }
  return action;
}

export function workflowRecoveryState(action: AutomationRecoveryAction, options: {
  failedStep?: string | null;
  nextInputPath?: string | null;
  nextInputFeasible?: boolean;
}): string {
  if (action === "none") {
    return "not-needed";
  }
  if (action === "submit-plan") {
    return "ready-to-submit";
  }
  if (action === "use-replay") {
    return "use-replay";
  }
  if (action === "change-idempotency-key") {
    return "idempotency-conflict";
  }
  if (action === "inspect-step-results") {
    return "inspect-step-results";
  }
  if (action === "refresh-plan" && options.nextInputPath === "expectedPlanId" && options.nextInputFeasible === true) {
    return "refresh-plan-id";
  }
  if (action === "refine-target" && options.nextInputPath === "recoveryPatches") {
    return "invalid-recovery-patch";
  }
  if (action === "refine-target") {
    return "refine-workflow-input";
  }
  if (action === "refresh-plan") {
    return "refresh-plan";
  }
  return action;
}

export function targetRefinementInputPaths(resolveKind: string): string[] {
  if (resolveKind === "dom") {
    return ["resolve.kind", "resolve.query.selector", "resolve.query.text", "resolve.query.role", "action.type"];
  }
  if (resolveKind === "uia") {
    return ["resolve.kind", "resolve.query.name", "resolve.query.automationId", "resolve.query.controlType", "resolve.query.className", "action.type"];
  }
  if (resolveKind === "text") {
    return ["resolve.kind", "resolve.query.text", "resolve.query.windowHandleHash", "action.type"];
  }
  if (resolveKind === "image") {
    return ["resolve.kind", "resolve.query.templateRef", "resolve.query.templatePath", "resolve.query.windowHandleHash", "action.type"];
  }
  if (resolveKind === "window-region") {
    return ["resolve.kind", "resolve.bounds", "resolve.query.windowTitle", "resolve.query.className", "action.type"];
  }
  if (resolveKind === "point") {
    return ["resolve.kind", "resolve.query.x", "resolve.query.y", "resolve.guardBounds", "action.type"];
  }
  return ["resolve.kind", "resolve.query", "action.type"];
}

export function summarizeVerificationEvaluation(checks: JsonObject[]): Pick<VerificationEvaluation, "checkCount" | "failedCount" | "failedCheckNames"> {
  const failedChecks = checks.filter((check) => check.passed === false);
  return {
    checkCount: checks.length,
    failedCount: failedChecks.length,
    failedCheckNames: failedChecks
      .map((check) => check.name)
      .filter((name): name is string => typeof name === "string" && name.length > 0)
      .slice(0, 8)
  };
}

export function evaluateAutomationVerification(options: {
  expected: JsonObject;
  resolvedTarget: JsonObject;
  verification: JsonObject;
  actionType: string;
  actionResult: JsonObject | null;
}): VerificationEvaluation {
  const checks: JsonObject[] = [];
  const addCheck = (name: string, expectedValue: unknown, actualValue: unknown): void => {
    if (expectedValue === undefined) {
      return;
    }
    checks.push({
      name,
      expected: expectedValue,
      actual: actualValue ?? null,
      passed: actualValue === expectedValue
    });
  };
  const addMinimumCheck = (name: string, expectedValue: unknown, actualValue: unknown): void => {
    if (expectedValue === undefined) {
      return;
    }
    const minimum = asNumber(expectedValue, Number.NaN);
    const actual = asNumber(actualValue, Number.NaN);
    checks.push({
      name,
      expectedMinimum: expectedValue,
      actual: Number.isFinite(actual) ? actual : null,
      passed: Number.isFinite(minimum) && Number.isFinite(actual) && actual >= minimum
    });
  };
  const addMaximumCheck = (name: string, expectedValue: unknown, actualValue: unknown): void => {
    if (expectedValue === undefined) {
      return;
    }
    const maximum = asNumber(expectedValue, Number.NaN);
    const actual = asNumber(actualValue, Number.NaN);
    checks.push({
      name,
      expectedMaximum: expectedValue,
      actual: Number.isFinite(actual) ? actual : null,
      passed: Number.isFinite(maximum) && Number.isFinite(actual) && actual <= maximum
    });
  };

  const { expected, resolvedTarget, verification, actionType, actionResult } = options;
  addCheck("route", expected.route, actionResult?.route ?? resolvedTarget.route ?? null);
  addCheck("actionEligible", expected.actionEligible, resolvedTarget.actionEligible);
  addMinimumCheck("minConfidence", expected.minConfidence, resolvedTarget.confidence);
  addMaximumCheck("maxStalenessMs", expected.maxStalenessMs, resolvedTarget.stalenessMs);

  const preview = asObject(verification.preview);
  const previewCaptureReliable = preview.captureReliable ?? (actionType === "preview" ? actionResult?.captureReliable : undefined);
  addCheck("previewCaptureReliable", expected.previewCaptureReliable, previewCaptureReliable);

  const screenshot = asObject(verification.screenshot);
  addCheck("screenshotCaptureReliable", expected.screenshotCaptureReliable, screenshot.captureReliable);
  addCheck("actionType", expected.actionType, actionResult?.type ?? actionType);
  addCheck("actionProvider", expected.actionProvider, actionResult?.provider ?? null);
  addCheck("pointerMoved", expected.pointerMoved, actionResult?.pointerMoved ?? null);
  addCheck("pointerClicked", expected.pointerClicked, actionResult?.pointerClicked ?? null);
  addCheck("foregroundChanged", expected.foregroundChanged, actionResult?.foregroundChanged ?? null);
  addCheck("valueLength", expected.valueLength, actionResult?.valueLength ?? null);

  if (checks.length === 0) {
    return { status: "not-requested", checks, ...summarizeVerificationEvaluation(checks) };
  }
  return {
    status: checks.every((check) => check.passed === true) ? "passed" : "failed",
    checks,
    ...summarizeVerificationEvaluation(checks)
  };
}

export function requiredIntrusiveImpact(tool: ToolDefinition): string {
  return tool.name === "window.focus"
    ? "foregroundMayChange"
    : tool.name === "window.restore"
      ? "windowMayRestore"
      : tool.name === "pointer.click"
        ? "pointerClicked"
        : tool.capability === "input.keyboard"
          ? "keyboardInput"
          : "pointerMoved";
}

export function preflightPlanSummary(tool: ToolDefinition, blockedReason: string, recommendedAction: string): JsonObject {
  return {
    status: "plan-blocked",
    readyToRun: false,
    willExecute: false,
    blockedReason,
    recommendedAction,
    policyLevel: tool.risk,
    plannedSteps: 0,
    plannedTools: [tool.name]
  };
}

export function preflightAuditSummary(reason: string): JsonObject {
  return {
    state: "skipped-plan-blocked",
    required: false,
    willWrite: false,
    written: false,
    reason
  };
}

export function preflightRecoverySummary(action: AutomationRecoveryAction, options: {
  reason: string;
  nextInputPath?: string;
  nextInputValue?: unknown;
  nextInputFeasible?: boolean;
  nextRetryClass?: AutomationRetryClass;
  profileGateProfiles?: string[];
}): JsonObject {
  return {
    status: "recommended",
    action,
    recoveryState: automationRecoveryState(action, {
      reason: options.reason,
      nextInputPath: options.nextInputPath ?? null,
      nextInputFeasible: options.nextInputFeasible ?? false,
      nextRetryClass: options.nextRetryClass
    }),
    nextTool: action === "none" ? null : "same-tool",
    nextEvidenceLevel: "summary",
    retryable: true,
    reason: options.reason,
    nextPlanRequired: true,
    nextRetryClass: options.nextRetryClass ?? "input-refinement",
    ...(options.nextInputPath ? { nextInputPath: options.nextInputPath } : {}),
    ...(Object.prototype.hasOwnProperty.call(options, "nextInputValue") ? { nextInputValue: options.nextInputValue } : {}),
    ...(typeof options.nextInputFeasible === "boolean" ? { nextInputFeasible: options.nextInputFeasible } : {}),
    ...(Array.isArray(options.profileGateProfiles) ? { profileGateProfiles: options.profileGateProfiles } : {})
  };
}

export function preflightExecutionSummary(tool: ToolDefinition, errorCode: string): JsonObject {
  return {
    state: "blocked",
    serial: true,
    plannedSteps: 0,
    stepsRun: 0,
    stoppedAt: null,
    failedStep: tool.name,
    errorCode
  };
}

export function automationPlanSummary(baseSummary: JsonObject, status: string, options: {
  readyToRun?: boolean;
  willExecute?: boolean;
  blockedReason?: string | null;
  recommendedAction?: string;
} = {}): JsonObject {
  return {
    ...baseSummary,
    status,
    readyToRun: options.readyToRun ?? status === "ready",
    willExecute: options.willExecute ?? false,
    blockedReason: options.blockedReason ?? null,
    recommendedAction: options.recommendedAction ?? "inspect"
  };
}

export function automationAuditSummary(auditRequired: boolean, state: string, options: {
  required?: boolean;
  willWrite?: boolean;
  written?: boolean;
  reason?: string | null;
  outcome?: string;
  audit?: JsonObject;
} = {}): JsonObject {
  const auditId = asString(options.audit?.auditId);
  return {
    state,
    required: options.required ?? auditRequired,
    willWrite: options.willWrite ?? false,
    written: options.written ?? false,
    reason: options.reason ?? null,
    ...(options.outcome ? { outcome: options.outcome } : {}),
    ...(auditId ? { auditId } : {})
  };
}

export function automationSkippedAuditSummary(auditRequired: boolean, state: string, reason: string, required = auditRequired): JsonObject {
  return automationAuditSummary(auditRequired, required ? state : "not-required", {
    required,
    reason
  });
}

export function automationRecoverySummary(action: AutomationRecoveryAction, options: {
  status?: string;
  retryable?: boolean;
  reason?: string | null;
  failedStep?: string | null;
  failedCheckNames?: string[];
  nextPlanRequired?: boolean;
  nextInputPath?: string | null;
  nextInputPaths?: string[];
  nextInputValue?: unknown;
  nextInputFeasible?: boolean;
  nextRetryClass?: AutomationRetryClass;
  retryDelayMs?: number | null;
  retryBudgetHint?: string | null;
  nextDiagnosticTool?: string | null;
  nextDiagnosticEvidenceLevel?: "summary" | "standard";
  nextDiagnosticInputPath?: string | null;
  nextDiagnosticInputValue?: unknown;
  nextDiagnosticInputFeasible?: boolean;
  nextDiagnosticProviders?: string[];
} = {}): JsonObject {
  return {
    status: options.status ?? (action === "none" ? "not-needed" : "recommended"),
    action,
    recoveryState: automationRecoveryState(action, {
      reason: options.reason,
      nextInputPath: options.nextInputPath ?? null,
      nextInputFeasible: options.nextInputFeasible ?? false,
      nextRetryClass: options.nextRetryClass ?? recoveryRetryClass(action),
      retryBudgetHint: options.retryBudgetHint ?? null
    }),
    nextTool: recoveryNextTool(action),
    nextEvidenceLevel: recoveryNextEvidenceLevel(action),
    retryable: options.retryable ?? action !== "none",
    reason: options.reason ?? null,
    nextPlanRequired: options.nextPlanRequired ?? ["adjust-budget", "refresh-plan", "change-idempotency-key"].includes(action),
    nextInputPath: options.nextInputPath ?? null,
    nextInputValue: options.nextInputValue ?? null,
    nextInputFeasible: options.nextInputFeasible ?? false,
    nextRetryClass: options.nextRetryClass ?? recoveryRetryClass(action),
    retryDelayMs: options.retryDelayMs ?? null,
    retryBudgetHint: options.retryBudgetHint ?? null,
    nextDiagnosticTool: options.nextDiagnosticTool ?? null,
    nextDiagnosticEvidenceLevel: options.nextDiagnosticEvidenceLevel ?? "summary",
    nextDiagnosticInputPath: options.nextDiagnosticInputPath ?? null,
    nextDiagnosticInputValue: options.nextDiagnosticInputValue ?? null,
    nextDiagnosticInputFeasible: options.nextDiagnosticInputFeasible ?? false,
    ...(options.nextDiagnosticProviders && options.nextDiagnosticProviders.length > 0 ? { nextDiagnosticProviders: options.nextDiagnosticProviders.slice(0, 4) } : {}),
    ...(options.nextInputPaths && options.nextInputPaths.length > 0 ? { nextInputPaths: options.nextInputPaths.slice(0, 8) } : {}),
    ...(options.failedStep ? { failedStep: options.failedStep } : {}),
    ...(options.failedCheckNames && options.failedCheckNames.length > 0 ? { failedCheckNames: options.failedCheckNames.slice(0, 8) } : {})
  };
}

export function automationExecutionSummary(plannedSteps: number, plannedScreenshots: number, state: string, options: {
  stepsRun?: number;
  stoppedAt?: number | null;
  failedStep?: string | null;
  failedTraceId?: string | null;
  errorCode?: string | null;
  lastStep?: string | null;
} = {}): JsonObject {
  return {
    state,
    serial: true,
    plannedSteps,
    plannedScreenshots,
    stepsRun: options.stepsRun ?? 0,
    stoppedAt: options.stoppedAt ?? null,
    ...(options.lastStep ? { lastStep: options.lastStep } : {}),
    ...(options.failedStep ? { failedStep: options.failedStep } : {}),
    ...(options.failedTraceId ? { failedTraceId: options.failedTraceId } : {}),
    ...(options.errorCode ? { errorCode: options.errorCode } : {})
  };
}

export function workflowAuditSummary(state: string, options: {
  reason?: string | null;
  outcome?: string;
  audit?: JsonObject;
  written?: boolean;
  willWrite?: boolean;
} = {}): JsonObject {
  const auditId = typeof options.audit?.auditId === "string" ? options.audit.auditId : "";
  return {
    state,
    required: true,
    willWrite: options.willWrite ?? false,
    written: options.written ?? false,
    reason: options.reason ?? null,
    ...(options.outcome ? { outcome: options.outcome } : {}),
    ...(auditId ? { auditId } : {})
  };
}

export function workflowRecoverySummary(action: AutomationRecoveryAction, options: {
  reason?: string | null;
  failedStep?: string | null;
  nextEvidenceLevel?: "summary" | "standard";
  retryable?: boolean;
  nextPlanRequired?: boolean;
  nextInputPath?: string | null;
  nextInputValue?: unknown;
  nextInputFeasible?: boolean;
  nextRetryClass?: AutomationRetryClass;
} = {}): JsonObject {
  const nextInputPath = options.nextInputPath ?? null;
  const nextInputFeasible = options.nextInputFeasible ?? false;
  return {
    status: action === "none" ? "not-needed" : "recommended",
    action,
    recoveryState: workflowRecoveryState(action, {
      failedStep: options.failedStep,
      nextInputPath,
      nextInputFeasible
    }),
    nextTool: action === "none" ? null : "workflow.run",
    nextEvidenceLevel: options.nextEvidenceLevel ?? (action === "inspect-step-results" ? "standard" : "summary"),
    retryable: options.retryable ?? action !== "none",
    reason: options.reason ?? null,
    nextPlanRequired: options.nextPlanRequired ?? false,
    nextRetryClass: options.nextRetryClass ?? recoveryRetryClass(action),
    ...(options.nextInputPath ? { nextInputPath: options.nextInputPath } : {}),
    ...(Object.prototype.hasOwnProperty.call(options, "nextInputValue") ? { nextInputValue: options.nextInputValue } : {}),
    ...(typeof options.nextInputFeasible === "boolean" ? { nextInputFeasible: options.nextInputFeasible } : {}),
    ...(options.failedStep ? { failedStep: options.failedStep } : {})
  };
}

export function workflowExecutionSummary(state: string, plannedSteps: number, options: {
  stepsRun?: number;
  stoppedAt?: number | null;
  failedStep?: string | null;
  failedTraceId?: string | null;
  errorCode?: string | null;
  lastStep?: string | null;
} = {}): JsonObject {
  return {
    state,
    serial: true,
    plannedSteps,
    stepsRun: options.stepsRun ?? 0,
    stoppedAt: options.stoppedAt ?? null,
    ...(options.lastStep ? { lastStep: options.lastStep } : {}),
    ...(options.failedStep ? { failedStep: options.failedStep } : {}),
    ...(options.failedTraceId ? { failedTraceId: options.failedTraceId } : {}),
    ...(options.errorCode ? { errorCode: options.errorCode } : {})
  };
}
