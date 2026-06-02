import { createHash } from "node:crypto";

import { RESPONSE_CONTROL_ARG_KEYS } from "./runtime-policy.js";
import type { JsonObject } from "./types.js";

export const MAX_IDEMPOTENCY_KEYS = 100;
export const AUTOMATION_STEP_REPLAY_PREFIX = "automation.step:";
export const WORKFLOW_RUN_REPLAY_PREFIX = "workflow.run:";

export type CompletedIdempotencyRecord = {
  planId: string;
  data: JsonObject;
  sourceAuditId?: string;
};

export type AutomationStepActionType = "preview" | "click" | "scroll" | "setValue" | "select";

export type AutomationPlannedStep = {
  index: number;
  tool: string;
  planned: boolean;
};

export type PlanDecisionOptions = {
  readyToRun?: boolean;
  willExecute?: boolean;
  blockedReason?: string | null;
  recommendedAction?: string;
};

export type WorkflowPlanContext = {
  plannedTools: string[];
  planInput: JsonObject;
  planInputFields: string[];
  currentPlanId: string;
  planSummary: (status: string, options?: PlanDecisionOptions) => JsonObject;
};

function asObject(value: unknown): JsonObject {
  return value && typeof value === "object" && !Array.isArray(value) ? value as JsonObject : {};
}

function asNumber(value: unknown, fallback: number): number {
  return typeof value === "number" && Number.isFinite(value) ? value : fallback;
}

function asString(value: unknown, fallback = ""): string {
  return typeof value === "string" ? value : fallback;
}

export function stableJson(value: unknown): string {
  if (Array.isArray(value)) {
    return `[${value.map((item) => stableJson(item)).join(",")}]`;
  }
  if (value && typeof value === "object") {
    const object = value as JsonObject;
    return `{${Object.keys(object).sort().map((key) => `${JSON.stringify(key)}:${stableJson(object[key])}`).join(",")}}`;
  }
  return JSON.stringify(value);
}

export function planId(value: JsonObject): string {
  return `plan_${createHash("sha256").update(stableJson(value)).digest("hex").slice(0, 24)}`;
}

export function planDiffEvidence(options: {
  status: "baseline" | "matched" | "changed";
  toolName: string;
  currentPlanId: string;
  expectedPlanId: string | null;
  idempotencyKey: string;
  plannedTools: string[];
  planInputFields: string[];
  reason: "dryRun" | "expectedPlanId" | "idempotencyKey";
  previousPlanId?: string | null;
  sourceAuditId?: string | null;
  nextInputPath?: "expectedPlanId" | "idempotencyKey";
  nextInputValue?: string | null;
  nextInputFeasible?: boolean;
  expectedPlanRefreshRequired?: boolean;
  idempotencyBindingAffected?: boolean;
}): JsonObject {
  const changed = options.status === "changed";
  const expectedPlanId = options.expectedPlanId ?? null;
  const previousPlanId = options.previousPlanId ?? (changed && expectedPlanId ? expectedPlanId : null);
  const nextInputPath = options.nextInputPath ?? "expectedPlanId";
  const nextInputValue = Object.prototype.hasOwnProperty.call(options, "nextInputValue")
    ? options.nextInputValue ?? null
    : options.currentPlanId;
  return {
    status: options.status,
    tool: options.toolName,
    comparison: options.reason === "idempotencyKey" ? "idempotencyKey" : expectedPlanId ? "expectedPlanId" : "none",
    reason: options.reason,
    changed,
    currentPlanId: options.currentPlanId,
    expectedPlanId,
    ...(previousPlanId ? { previousPlanId } : {}),
    ...(options.idempotencyKey.length > 0 ? { idempotencyKey: options.idempotencyKey } : {}),
    ...(options.sourceAuditId ? { sourceAuditId: options.sourceAuditId } : {}),
    expectedPlanKnown: Boolean(expectedPlanId),
    fieldDiffAvailable: false,
    expectedPlanRefreshRequired: options.expectedPlanRefreshRequired ?? changed,
    submitPlanRequired: options.status === "baseline",
    idempotencyBindingAffected: options.idempotencyBindingAffected ?? (changed && options.idempotencyKey.length > 0),
    responseControlExcluded: true,
    responseControlArgsExcluded: [...RESPONSE_CONTROL_ARG_KEYS],
    planInputFields: options.planInputFields,
    plannedTools: options.plannedTools,
    nextInputPath,
    nextInputValue,
    nextInputFeasible: options.nextInputFeasible ?? true
  };
}

export function buildAutomationStepPlan(options: {
  actionType: AutomationStepActionType;
  actionToolName: string;
  verifyArgs: JsonObject;
  budgetArgs: JsonObject;
  expectedVerification: JsonObject;
}): {
  maxSteps: number;
  maxScreenshots: number;
  plannedSteps: number;
  plannedScreenshots: number;
  plannedStepResults: AutomationPlannedStep[];
  budget: JsonObject;
  auditRequired: boolean;
  sideEffects: string[];
  policyClassification: JsonObject;
  planSummary: JsonObject;
  hasExpectedVerification: boolean;
} {
  const expectedCheckNames = Object.keys(options.expectedVerification);
  const hasExpectedVerification = expectedCheckNames.length > 0;
  const maxSteps = Math.max(1, Math.min(asNumber(options.budgetArgs.maxSteps, 4), 4));
  const maxScreenshots = Math.max(0, Math.min(asNumber(options.budgetArgs.maxScreenshots, 1), 1));
  const plannedSteps = 1
    + 1
    + (options.verifyArgs.preview === true && options.actionType !== "preview" ? 1 : 0)
    + (options.verifyArgs.screenshot === true ? 1 : 0)
    + (hasExpectedVerification ? 1 : 0);
  const plannedScreenshots = options.verifyArgs.screenshot === true ? 1 : 0;
  let plannedIndex = 0;
  const plannedStepResults: AutomationPlannedStep[] = [
    { index: plannedIndex++, tool: "target.resolve", planned: true },
    { index: plannedIndex++, tool: options.actionToolName, planned: true },
    ...(options.verifyArgs.preview === true && options.actionType !== "preview" ? [{ index: plannedIndex++, tool: "target.preview", planned: true }] : []),
    ...(options.verifyArgs.screenshot === true ? [{ index: plannedIndex++, tool: "screenshot.capture", planned: true }] : []),
    ...(hasExpectedVerification ? [{ index: plannedIndex++, tool: "automation.verify", planned: true }] : [])
  ];
  const budget = {
    maxSteps,
    maxScreenshots,
    plannedSteps,
    plannedScreenshots,
    screenshotAllowed: plannedScreenshots <= maxScreenshots,
    screenshotRequested: plannedScreenshots > 0
  };
  const auditRequired = options.actionType !== "preview" || options.verifyArgs.screenshot === true || hasExpectedVerification;
  const sideEffects = [
    ...(options.actionType === "click" ? ["semanticClick"] : []),
    ...(options.actionType === "scroll" ? ["semanticScroll"] : []),
    ...(options.actionType === "setValue" ? ["semanticSetValue"] : []),
    ...(options.actionType === "select" ? ["semanticSelect"] : []),
    ...(options.verifyArgs.screenshot === true ? ["screenshotCapture"] : [])
  ];
  const policyClassification = {
    level: options.actionType !== "preview"
      ? "low-impact-action"
      : options.verifyArgs.screenshot === true
        ? "verification-capture"
        : "observe-only",
    actionType: options.actionType,
    auditRequired,
    sideEffects,
    verificationRequired: options.verifyArgs.preview === true || options.verifyArgs.screenshot === true || hasExpectedVerification
  };
  const planSummary = {
    serial: true,
    actionType: options.actionType,
    policyLevel: policyClassification.level,
    auditRequired,
    verificationRequired: policyClassification.verificationRequired,
    expectedVerificationRequired: hasExpectedVerification,
    expectedCheckCount: expectedCheckNames.length,
    expectedCheckNames,
    screenshotRequested: plannedScreenshots > 0,
    plannedSteps,
    plannedScreenshots,
    maxSteps,
    maxScreenshots,
    plannedTools: plannedStepResults.map((step) => step.tool),
    sideEffects
  };

  return {
    maxSteps,
    maxScreenshots,
    plannedSteps,
    plannedScreenshots,
    plannedStepResults,
    budget,
    auditRequired,
    sideEffects,
    policyClassification,
    planSummary,
    hasExpectedVerification
  };
}

export function buildWorkflowPlan(options: {
  steps: unknown[];
  maxSteps: number;
  recoveryPatchSummary: JsonObject;
  recoveryPatchProvenance: JsonObject;
}): WorkflowPlanContext {
  const plannedTools = options.steps.map((step) => asString(asObject(step).tool));
  const planInput = {
    steps: options.steps.map((step) => {
      const stepObject = asObject(step);
      return {
        tool: asString(stepObject.tool),
        arguments: stepObject.arguments ?? {}
      };
    }),
    serial: true,
    maxSteps: options.maxSteps
  };
  const currentPlanId = planId(planInput);
  const planInputFields = Object.keys(planInput);
  const planSummary = (status: string, decisionOptions: PlanDecisionOptions = {}): JsonObject => ({
    serial: true,
    status,
    readyToRun: decisionOptions.readyToRun ?? status === "ready",
    willExecute: decisionOptions.willExecute ?? false,
    blockedReason: decisionOptions.blockedReason ?? null,
    recommendedAction: decisionOptions.recommendedAction ?? "inspect",
    plannedSteps: options.steps.length,
    maxSteps: options.maxSteps,
    plannedTools,
    ...options.recoveryPatchSummary,
    ...options.recoveryPatchProvenance
  });

  return {
    plannedTools,
    planInput,
    planInputFields,
    currentPlanId,
    planSummary
  };
}
