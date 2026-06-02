import os from "node:os";
import { randomUUID } from "node:crypto";
import { mkdir, readdir, readFile, stat } from "node:fs/promises";
import { join } from "node:path";
import {
  maaClick,
  maaCapture,
  maaHealth,
  maaScroll,
  resolveMaaImage,
  resolveMaaText,
  resolveMaaWindowRegion,
  runMaaPipeline
} from "@windows-control-mcp/maa-provider";

import {
  hostClipboardGet,
  HostExecProbeError,
  hostInputKey,
  hostInputType,
  hostPointerClick,
  hostPointerMove,
  hostScreenshotCapture,
  hostUiaFind,
  hostUiaInvoke,
  hostUiaSelect,
  hostUiaSetValue,
  hostUiaScroll,
  hostWindowActive,
  hostWindowFocus,
  hostWindowList,
  hostWindowRestore,
  isHostExecProbeAvailable,
  shutdownHostTransport
} from "./host-exec-probe.js";
import { domCapture, domClick, domFind, domHealth, domScroll, domSelect, domSetValue } from "./dom-provider.js";
import { activeWindow, isWindows, listWindows, readClipboard, writeClipboard } from "./windows-probe.js";
import {
  auditRecordMatches,
  compactAuditRecord,
  isSafeAuditId
} from "./audit-record.js";
import {
  windowsHostStatusEvidence as hostStatusEvidence
} from "./windows-host-status.js";
import {
  captureFailureProvider,
  providerErrorCode,
  providerErrorEvidence,
  windowsHostProviderErrorEvidence as hostErrorEvidence
} from "./provider-error.js";
import {
  attachProviderActionHints,
  createProviderHealthBaseStatuses,
  providerHealthRecoveryHint,
  summarizeProviderHealth
} from "./provider-diagnostics.js";
import { windowsHostActionFailure, windowsHostActionSuccessEvidence } from "./windows-host-action-result.js";
import { workflowStepEvidence } from "./workflow-step-evidence.js";
import {
  applyWorkflowRecoveryPatches,
  currentWorkflowRecoveryPatchEvidence,
  parseWorkflowRecoveryPatches,
  storedWorkflowRecoveryPatchEvidence,
  workflowInnerRecoveryHints,
  workflowRecoveryPatchProvenance,
  workflowRecoveryPatchSummary
} from "./workflow-recovery-patch.js";
import {
  automationAuditSummary,
  automationExecutionSummary,
  automationFailureRetryClass,
  automationPlanSummary,
  automationRecoverySummary,
  automationSkippedAuditSummary,
  evaluateAutomationVerification,
  preflightAuditSummary,
  preflightExecutionSummary,
  preflightPlanSummary,
  preflightRecoverySummary,
  requiredIntrusiveImpact,
  retryDelayMsFromEvidence,
  targetRefinementInputPaths,
  workflowAuditSummary,
  workflowExecutionSummary,
  workflowRecoverySummary,
  type AutomationRecoveryAction
} from "./runtime-decisions.js";
import {
  RESPONSE_CONTROL_ARG_KEYS,
  WORKFLOW_ALLOWLIST,
  WORKFLOW_MAX_STEPS,
  buildPolicyManifest,
  fullAutoReason,
  includesImpact,
  isExplicitEnvOnlyToolName,
  isIntrusive,
  isProfileGateableToolName,
  isToolProfileAcknowledgementWaived,
  isWorkflowPhysicalInputToolName,
  isWorkflowSystemToolName,
  listProfileGateProfiles,
  runtimeDir,
  stripResponseControlArgs,
  stripWorkflowStepResponseControlArgs
} from "./runtime-policy.js";
import {
  AUTOMATION_STEP_REPLAY_PREFIX,
  MAX_IDEMPOTENCY_KEYS,
  WORKFLOW_RUN_REPLAY_PREFIX,
  buildAutomationStepPlan,
  buildWorkflowPlan,
  planDiffEvidence,
  planId,
  type AutomationStepActionType,
  type CompletedIdempotencyRecord
} from "./runtime-plan.js";
import { createAdminRequest, runArgvOnly, writeAuditRecord } from "./optional-actions.js";
import { failure, nowMs, success } from "./result.js";
import {
  DEFAULT_TOOL_NAMES,
  HIDDEN_TOOL_NAMES,
  TOOL_BY_NAME,
  isDomProviderEnabled,
  isMaaLowImpactActionEnabled,
  listCapabilityStates,
  listVisibleToolDefinitions,
  isToolEnabled,
  isTrustedFullAuto,
  resolveAutomationProfile
} from "./tool-catalog.js";
import type { JsonObject, ProviderStatus, RuntimeEnv, ToolDefinition, ToolResult } from "./types.js";

type Session = {
  id: string;
  createdAt: number;
  expiresAt: number;
  cursor: number;
  events: JsonObject[];
  hints: JsonObject;
  windowSummary: JsonObject[];
};

const DEFAULT_TTL_MS = 300_000;
const MAX_TTL_MS = 1_800_000;
const SCREENSHOT_MIN_INTERVAL_MS = 1000;
const unknownTool: ToolDefinition = {
  name: "unknown",
  title: "Unknown",
  description: "Unknown tool",
  capability: "unknown",
  provider: "core",
  risk: "read",
  defaultVisible: false,
  inputSchema: { type: "object" }
};

function asObject(value: unknown): JsonObject {
  return value && typeof value === "object" && !Array.isArray(value) ? value as JsonObject : {};
}

function asNumber(value: unknown, fallback: number): number {
  return typeof value === "number" && Number.isFinite(value) ? value : fallback;
}

function asBoundedInteger(value: unknown, fallback: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, Math.trunc(asNumber(value, fallback))));
}

function asString(value: unknown, fallback = ""): string {
  return typeof value === "string" ? value : fallback;
}

function asStringArray(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : [];
}

export class WindowsControlRuntime {
  private readonly sessions = new Map<string, Session>();
  private readonly resolvedTargets = new Map<string, JsonObject>();
  private readonly completedIdempotencyKeys = new Map<string, CompletedIdempotencyRecord>();
  private lastScreenshotAt = 0;

  constructor(private readonly env: RuntimeEnv = process.env) {}

  async dispose(): Promise<void> {
    await shutdownHostTransport(this.env);
  }

  private rememberCompletedIdempotencyRecord(replayKey: string, record: CompletedIdempotencyRecord): void {
    this.completedIdempotencyKeys.set(replayKey, record);
    const replayPrefix = replayKey.includes(":") ? replayKey.slice(0, replayKey.indexOf(":") + 1) : "";
    let namespaceCount = 0;
    for (const key of this.completedIdempotencyKeys.keys()) {
      if (replayPrefix.length === 0 || key.startsWith(replayPrefix)) {
        namespaceCount += 1;
      }
    }
    while (namespaceCount > MAX_IDEMPOTENCY_KEYS) {
      let oldest: string | null = null;
      for (const key of this.completedIdempotencyKeys.keys()) {
        if (replayPrefix.length === 0 || key.startsWith(replayPrefix)) {
          oldest = key;
          break;
        }
      }
      if (oldest === null) {
        break;
      }
      this.completedIdempotencyKeys.delete(oldest);
      namespaceCount -= 1;
    }
  }

  listTools(): ToolDefinition[] {
    return listVisibleToolDefinitions(this.env);
  }

  async runTool(name: string, rawArgs: unknown = {}): Promise<ToolResult> {
    const startedAt = nowMs();
    const tool = TOOL_BY_NAME.get(name);
    const args = stripResponseControlArgs(asObject(rawArgs));

    if (!tool) {
      return failure(unknownTool, startedAt, "validation_failed", `Unknown tool: ${name}`, "Use capabilities.list or tools/list to inspect supported tools.", {
        recoverable: false,
        evidence: { name }
      });
    }

    if (!isToolEnabled(tool, this.env)) {
      const explicitEnvOnly = isExplicitEnvOnlyToolName(tool.name);
      const profileGateable = isProfileGateableToolName(tool.name);
      const profileGateProfiles = listProfileGateProfiles(tool.name);
      const planSummary = preflightPlanSummary(tool, "capability", "enable-capability");
      const auditSummary = preflightAuditSummary("capability_disabled");
      const recoverySummary = preflightRecoverySummary("refresh-plan", {
        reason: "capability_disabled",
        nextInputPath: tool.enableEnv ? `env.${tool.enableEnv}` : "automationProfile",
        nextInputValue: tool.enableEnv ? "1" : resolveAutomationProfile(this.env),
        nextInputFeasible: false,
        nextRetryClass: "plan-refresh",
        profileGateProfiles
      });
      const executionSummary = preflightExecutionSummary(tool, "capability_disabled");
      return failure(tool, startedAt, "capability_disabled", `${tool.name} is hidden because ${tool.capability} is disabled.`, `Set ${tool.enableEnv}=1 only for a trusted profile, then retry.`, {
        evidence: {
          enableEnv: tool.enableEnv,
          defaultVisible: tool.defaultVisible,
          explicitEnvOnly,
          profileGateable,
          profileGateProfiles,
          automationProfile: resolveAutomationProfile(this.env),
          planSummary,
          auditSummary,
          recoverySummary,
          executionSummary
        }
      });
    }

    const profileWaivesAcknowledgement = isToolProfileAcknowledgementWaived(tool, this.env);

    if (isIntrusive(tool) && !profileWaivesAcknowledgement && args.acknowledgeIntrusive !== true) {
      const planSummary = preflightPlanSummary(tool, "acknowledgeIntrusive", "submit-plan");
      const auditSummary = preflightAuditSummary("acknowledgeIntrusive");
      const recoverySummary = preflightRecoverySummary("submit-plan", {
        reason: "acknowledgeIntrusive",
        nextInputPath: "acknowledgeIntrusive",
        nextInputValue: true,
        nextInputFeasible: true,
        nextRetryClass: "input-refinement"
      });
      const executionSummary = preflightExecutionSummary(tool, "intrusive_ack_required");
      return failure(tool, startedAt, "intrusive_ack_required", `${tool.name} requires acknowledgeIntrusive=true.`, "Provide acknowledgeIntrusive=true, reason, and expectedImpact after reviewing the risk.", {
        evidence: {
          risk: tool.risk,
          automationProfile: resolveAutomationProfile(this.env),
          planSummary,
          auditSummary,
          recoverySummary,
          executionSummary
        }
      });
    }

    if (isIntrusive(tool) && !profileWaivesAcknowledgement && asString(args.reason).trim().length === 0) {
      const planSummary = preflightPlanSummary(tool, "reason", "submit-plan");
      const auditSummary = preflightAuditSummary("reason");
      const recoverySummary = preflightRecoverySummary("submit-plan", {
        reason: "reason",
        nextInputPath: "reason",
        nextInputValue: null,
        nextInputFeasible: false,
        nextRetryClass: "input-refinement"
      });
      const executionSummary = preflightExecutionSummary(tool, "intrusive_ack_required");
      return failure(tool, startedAt, "intrusive_ack_required", `${tool.name} requires a reason.`, "Provide a concise reason for the intrusive or high-risk operation.", {
        evidence: {
          risk: tool.risk,
          automationProfile: resolveAutomationProfile(this.env),
          planSummary,
          auditSummary,
          recoverySummary,
          executionSummary
        }
      });
    }

    if (tool.risk === "intrusive" && !profileWaivesAcknowledgement) {
      const requiredImpact = requiredIntrusiveImpact(tool);
      if (!includesImpact(args, requiredImpact)) {
        const planSummary = preflightPlanSummary(tool, "expectedImpact", "submit-plan");
        const auditSummary = preflightAuditSummary("expectedImpact");
        const recoverySummary = preflightRecoverySummary("submit-plan", {
          reason: "expectedImpact",
          nextInputPath: "expectedImpact",
          nextInputValue: requiredImpact,
          nextInputFeasible: true,
          nextRetryClass: "input-refinement"
        });
        const executionSummary = preflightExecutionSummary(tool, "intrusive_ack_required");
        return failure(tool, startedAt, "intrusive_ack_required", `${tool.name} requires expectedImpact to include ${requiredImpact}.`, "Add the required expectedImpact after reviewing the visible side effect.", {
          evidence: {
            risk: tool.risk,
            requiredImpact,
            automationProfile: resolveAutomationProfile(this.env),
            planSummary,
            auditSummary,
            recoverySummary,
            executionSummary
          }
        });
      }
    }

    try {
      switch (name) {
        case "health":
          return this.health(tool, startedAt);
        case "capabilities.list":
          return this.capabilities(tool, startedAt, args);
        case "provider.health":
          return this.providerHealth(tool, startedAt, args);
        case "observe.start":
          return this.observeStart(tool, startedAt, args);
        case "observe.snapshot":
          return this.observeSnapshot(tool, startedAt, args);
        case "observe.events":
          return this.observeEvents(tool, startedAt, args);
        case "observe.stop":
          return this.observeStop(tool, startedAt, args);
        case "automation.step":
          return this.automationStep(tool, startedAt, args);
        case "target.resolve":
          return this.targetResolve(tool, startedAt, args);
        case "target.preview":
          return this.targetPreview(tool, startedAt, args);
        case "action.click":
          return this.actionClick(tool, startedAt, args);
        case "action.scroll":
          return this.actionScroll(tool, startedAt, args);
        case "screenshot.capture":
          return this.screenshotCapture(tool, startedAt, args);
        case "window.list":
          return this.windowList(tool, startedAt, args);
        case "window.active":
          return this.windowActive(tool, startedAt);
        case "clipboard.get":
          return this.clipboardGet(tool, startedAt, args);
        case "clipboard.set":
          return this.clipboardSet(tool, startedAt, args);
        case "dom.find":
          return this.domFindTool(tool, startedAt, args);
        case "action.setValue":
          return this.actionSetValue(tool, startedAt, args);
        case "action.select":
          return this.actionSelect(tool, startedAt, args);
        case "window.focus":
          return this.windowFocus(tool, startedAt, args);
        case "window.restore":
          return this.windowRestore(tool, startedAt, args);
        case "pointer.move":
          return this.pointerMove(tool, startedAt, args);
        case "pointer.click":
          return this.pointerClick(tool, startedAt, args);
        case "input.type":
          return this.inputType(tool, startedAt, args);
        case "input.key":
          return this.inputKey(tool, startedAt, args);
        case "admin.request":
          return this.adminRequest(tool, startedAt, args);
        case "exec.run":
          return this.execRun(tool, startedAt, args);
        case "workflow.run":
          return this.workflowRun(tool, startedAt, args);
        case "audit.query":
          return this.auditQuery(tool, startedAt, args);
        case "maa.run":
          return this.maaRun(tool, startedAt, args);
        default:
          return failure(tool, startedAt, "validation_failed", `No handler registered for ${name}.`, "Check the tool catalog and implementation.", {
            recoverable: false
          });
      }
    } catch (error) {
      return failure(tool, startedAt, "provider_unavailable", error instanceof Error ? error.message : String(error), "Check provider.health for diagnostics.", {
        evidence: { errorName: error instanceof Error ? error.name : typeof error }
      });
    }
  }

  private health(tool: ToolDefinition, startedAt: number): ToolResult {
    const visibleTools = this.listTools().map((item) => item.name);
    return success(tool, startedAt, {
      name: "windows-control-mcp",
      version: "0.1.0",
      pid: process.pid,
      platform: process.platform,
      arch: process.arch,
      node: process.version,
      hostname: os.hostname(),
      defaultTools: [...DEFAULT_TOOL_NAMES],
      visibleTools,
      hiddenTools: [...HIDDEN_TOOL_NAMES],
      trustedFullAuto: isTrustedFullAuto(this.env),
      automationProfile: resolveAutomationProfile(this.env),
      agentAutoStart: false,
      heavyProvidersStarted: false
    }, {
      evidence: {
        cwd: process.cwd(),
        automationProfile: resolveAutomationProfile(this.env),
        policy: isTrustedFullAuto(this.env)
          ? "Automation profile is enabled; profile-allowed tools are visible and per-call acknowledgement is waived."
          : "MCP adapter does not auto-start the agent or native providers."
      }
    });
  }

  private capabilities(tool: ToolDefinition, startedAt: number, args: JsonObject): ToolResult {
    const includeHidden = args.includeHidden === true;
    const visibleTools = this.listTools().map((item) => item.name);
    const enabledOptionalTools = this.listTools().filter((item) => !item.defaultVisible).map((item) => item.name);
    const tools = includeHidden ? [...new Set([...DEFAULT_TOOL_NAMES, ...HIDDEN_TOOL_NAMES, ...visibleTools])] : visibleTools;
    return success(tool, startedAt, {
      tools,
      defaultTools: [...DEFAULT_TOOL_NAMES],
      hiddenTools: includeHidden ? [...HIDDEN_TOOL_NAMES] : [],
      capabilities: listCapabilityStates(this.env),
      policyManifest: buildPolicyManifest(this.env, visibleTools, enabledOptionalTools)
    }, {
      evidence: {
        trustedFullAuto: isTrustedFullAuto(this.env),
        automationProfile: resolveAutomationProfile(this.env),
        enabledOptionalTools
      }
    });
  }

  private async providerHealth(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const requested = new Set(asStringArray(args.providers));
    const domStatus = await this.domProviderStatus();
    const maaStatus = await this.maaProviderStatus();
    const hostSupported = isWindows();
    const baseStatuses = createProviderHealthBaseStatuses({
      env: this.env,
      hostBuilt: isHostExecProbeAvailable(this.env),
      hostSupported,
      maaStatus,
      domStatus
    });
    const statuses = attachProviderActionHints(baseStatuses, this.env);
    const requestedProviders = [...requested];
    const healthSummary = summarizeProviderHealth(statuses, requestedProviders);
    return success(tool, startedAt, healthSummary.data, {
      warnings: healthSummary.warnings,
      evidence: { requested: requestedProviders }
    });
  }

  private async observeStart(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const ttlMs = Math.max(1000, Math.min(asNumber(args.ttlMs, DEFAULT_TTL_MS), MAX_TTL_MS));
    const sessionId = `obs_${randomUUID()}`;
    const includeWindowSummary = args.includeWindowSummary !== false;
    const windowSummary = includeWindowSummary ? await this.safeWindowSummary(20) : [];
    const session: Session = {
      id: sessionId,
      createdAt: nowMs(),
      expiresAt: nowMs() + ttlMs,
      cursor: 0,
      events: [],
      hints: asObject(args.hints),
      windowSummary
    };
    this.sessions.set(sessionId, session);

    return success(tool, startedAt, {
      sessionId,
      ttlMs,
      expiresAt: new Date(session.expiresAt).toISOString(),
      providerState: "lightweight",
      initialWindowSummary: windowSummary,
      budget: {
        screenshotsStarted: 0,
        fullUiaScansStarted: 0,
        ocrJobsStarted: 0
      }
    }, {
      evidence: {
        policy: "No screenshot, OCR, or full UIA scan was started."
      }
    });
  }

  private observeSnapshot(tool: ToolDefinition, startedAt: number, args: JsonObject): ToolResult {
    const session = this.getLiveSession(asString(args.sessionId));
    if (!session) {
      return failure(tool, startedAt, "target_not_found", "Observation session was not found or expired.", "Call observe.start to create a fresh session.");
    }
    return success(tool, startedAt, {
      sessionId: session.id,
      createdAt: new Date(session.createdAt).toISOString(),
      expiresAt: new Date(session.expiresAt).toISOString(),
      knownWindows: session.windowSummary,
      eventCursor: session.cursor,
      budgetUsage: {
        eventsBuffered: session.events.length,
        screenshotsStarted: 0,
        fullUiaScansStarted: 0,
        ocrJobsStarted: 0
      }
    }, {
      stalenessMs: nowMs() - session.createdAt,
      evidence: { cacheOnly: true }
    });
  }

  private observeEvents(tool: ToolDefinition, startedAt: number, args: JsonObject): ToolResult {
    const session = this.getLiveSession(asString(args.sessionId));
    if (!session) {
      return failure(tool, startedAt, "target_not_found", "Observation session was not found or expired.", "Call observe.start to create a fresh session.");
    }
    const cursor = Math.max(0, asNumber(args.cursor, 0));
    const limit = Math.max(1, Math.min(asNumber(args.limit, 25), 100));
    const events = session.events.slice(cursor, cursor + limit);
    return success(tool, startedAt, {
      sessionId: session.id,
      cursor,
      nextCursor: Math.min(session.events.length, cursor + events.length),
      events,
      bounded: true
    }, {
      evidence: { bufferSize: session.events.length }
    });
  }

  private observeStop(tool: ToolDefinition, startedAt: number, args: JsonObject): ToolResult {
    const sessionId = asString(args.sessionId);
    const existed = this.sessions.delete(sessionId);
    return success(tool, startedAt, {
      sessionId,
      stopped: existed
    }, {
      evidence: { releasedBuffers: existed }
    });
  }

  private async automationStep(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const resolveTool = TOOL_BY_NAME.get("target.resolve");
    const previewTool = TOOL_BY_NAME.get("target.preview");
    const clickTool = TOOL_BY_NAME.get("action.click");
    const scrollTool = TOOL_BY_NAME.get("action.scroll");
    const setValueTool = TOOL_BY_NAME.get("action.setValue");
    const selectTool = TOOL_BY_NAME.get("action.select");
    const screenshotTool = TOOL_BY_NAME.get("screenshot.capture");
    if (!resolveTool || !previewTool || !clickTool || !scrollTool || !setValueTool || !selectTool || !screenshotTool) {
      return failure(tool, startedAt, "validation_failed", "automation.step requires the default target, action, and screenshot tools.", "Check the tool catalog registration.", {
        recoverable: false
      });
    }

    const goal = asString(args.goal);
    const reason = asString(args.reason, goal || "automation.step");
    const dryRun = args.dryRun === true;
    const expectedPlanId = asString(args.expectedPlanId);
    const idempotencyKey = asString(args.idempotencyKey);
    const stepReplayKey = idempotencyKey.length > 0 ? `${AUTOMATION_STEP_REPLAY_PREFIX}${idempotencyKey}` : "";
    const resolveArgs = asObject(args.resolve);
    if (Object.keys(resolveArgs).length === 0) {
      return failure(tool, startedAt, "validation_failed", "automation.step requires resolve.", "Provide a resolve object with kind and target query data.");
    }

    const actionArgs = asObject(args.action);
    const rawActionType = asString(actionArgs.type, "preview");
    if (!["preview", "click", "scroll", "setValue", "select"].includes(rawActionType)) {
      return failure(tool, startedAt, "validation_failed", `Unsupported automation.step action type: ${rawActionType}`, "Use preview, click, scroll, setValue, or select.");
    }
    const actionType = rawActionType as AutomationStepActionType;
    const actionTool = actionType === "preview"
      ? previewTool
      : actionType === "click"
        ? clickTool
        : actionType === "scroll"
          ? scrollTool
          : actionType === "setValue"
            ? setValueTool
            : selectTool;

    const verifyArgs = asObject(args.verify);
    const expectedVerification = asObject(verifyArgs.expected);
    const budgetArgs = asObject(args.budget);
    const {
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
    } = buildAutomationStepPlan({
      actionType,
      actionToolName: actionTool.name,
      verifyArgs,
      budgetArgs,
      expectedVerification
    });
    if (plannedSteps > maxSteps) {
      const blockedPlanSummary = automationPlanSummary(planSummary, "budget-blocked", {
        readyToRun: false,
        blockedReason: "maxSteps",
        recommendedAction: "adjust-budget"
      });
      const auditSummary = automationSkippedAuditSummary(auditRequired, "skipped-budget", "maxSteps");
      const recoverySummary = automationRecoverySummary("adjust-budget", {
        reason: "maxSteps",
        failedStep: "budget",
        nextPlanRequired: true,
        nextInputPath: "budget.maxSteps",
        nextInputValue: plannedSteps <= 4 ? plannedSteps : null,
        nextInputFeasible: plannedSteps <= 4,
        nextRetryClass: "budget-adjustment",
        retryBudgetHint: "budget.maxSteps"
      });
      const executionSummary = automationExecutionSummary(plannedSteps, plannedScreenshots, "blocked", {
        failedStep: "budget",
        errorCode: "budget_exceeded"
      });
      return failure(tool, startedAt, "budget_exceeded", `automation.step planned ${plannedSteps} steps, exceeding budget.maxSteps=${maxSteps}.`, "Increase budget.maxSteps or remove preview/screenshot verification.", {
        evidence: {
          automationProfile: resolveAutomationProfile(this.env),
          budget,
          plannedSteps,
          plannedScreenshots,
          plannedStepResults,
          policyClassification,
          planSummary: blockedPlanSummary,
          auditSummary,
          recoverySummary,
          executionSummary
        }
      });
    }
    if (plannedScreenshots > maxScreenshots) {
      const blockedPlanSummary = automationPlanSummary(planSummary, "budget-blocked", {
        readyToRun: false,
        blockedReason: "maxScreenshots",
        recommendedAction: "adjust-budget"
      });
      const auditSummary = automationSkippedAuditSummary(auditRequired, "skipped-budget", "maxScreenshots");
      const recoverySummary = automationRecoverySummary("adjust-budget", {
        reason: "maxScreenshots",
        failedStep: "budget",
        nextPlanRequired: true,
        nextInputPath: "budget.maxScreenshots",
        nextInputValue: plannedScreenshots <= 1 ? plannedScreenshots : null,
        nextInputFeasible: plannedScreenshots <= 1,
        nextRetryClass: "budget-adjustment",
        retryBudgetHint: "budget.maxScreenshots"
      });
      const executionSummary = automationExecutionSummary(plannedSteps, plannedScreenshots, "blocked", {
        failedStep: "budget",
        errorCode: "budget_exceeded"
      });
      return failure(tool, startedAt, "budget_exceeded", `automation.step planned ${plannedScreenshots} screenshot captures, exceeding budget.maxScreenshots=${maxScreenshots}.`, "Increase budget.maxScreenshots or remove screenshot verification.", {
        evidence: {
          automationProfile: resolveAutomationProfile(this.env),
          budget,
          plannedSteps,
          plannedScreenshots,
          plannedStepResults,
          policyClassification,
          planSummary: blockedPlanSummary,
          auditSummary,
          recoverySummary,
          executionSummary
        }
      });
    }
    if (["setValue", "select"].includes(actionType) && typeof actionArgs.value !== "string") {
      const blockedPlanSummary = automationPlanSummary(planSummary, "plan-blocked", {
        readyToRun: false,
        blockedReason: "action.value",
        recommendedAction: "submit-plan"
      });
      const auditSummary = automationSkippedAuditSummary(auditRequired, "skipped-plan-blocked", "action.value");
      const recoverySummary = automationRecoverySummary("refine-target", {
        reason: "action.value",
        failedStep: "plan",
        nextPlanRequired: true,
        nextInputPath: "action.value",
        nextInputValue: null,
        nextInputFeasible: false,
        nextRetryClass: "input-refinement"
      });
      const executionSummary = automationExecutionSummary(plannedSteps, plannedScreenshots, "blocked", {
        failedStep: "plan",
        errorCode: "validation_failed"
      });
      return failure(tool, startedAt, "validation_failed", `automation.step action ${actionType} requires action.value.`, "Provide action.value as a string.", {
        evidence: {
          automationProfile: resolveAutomationProfile(this.env),
          budget,
          plannedSteps,
          plannedScreenshots,
          plannedStepResults,
          policyClassification,
          planSummary: blockedPlanSummary,
          auditSummary,
          recoverySummary,
          executionSummary
        }
      });
    }
    if (!actionTool.defaultVisible && !isToolEnabled(actionTool, this.env)) {
      const explicitEnvOnly = isExplicitEnvOnlyToolName(actionTool.name);
      const profileGateable = isProfileGateableToolName(actionTool.name);
      const profileGateProfiles = listProfileGateProfiles(actionTool.name);
      const blockedPlanSummary = automationPlanSummary(planSummary, "plan-blocked", {
        readyToRun: false,
        blockedReason: "capability",
        recommendedAction: "enable-capability"
      });
      const auditSummary = automationSkippedAuditSummary(auditRequired, "skipped-plan-blocked", "capability_disabled");
      const recoverySummary = automationRecoverySummary("refresh-plan", {
        reason: "capability_disabled",
        failedStep: actionTool.name,
        nextPlanRequired: true,
        nextInputPath: actionTool.enableEnv ? `env.${actionTool.enableEnv}` : "automationProfile",
        nextInputValue: actionTool.enableEnv ? "1" : resolveAutomationProfile(this.env),
        nextInputFeasible: false,
        nextRetryClass: "plan-refresh"
      });
      Object.assign(recoverySummary, { profileGateProfiles });
      const executionSummary = automationExecutionSummary(plannedSteps, plannedScreenshots, "blocked", {
        failedStep: actionTool.name,
        errorCode: "capability_disabled"
      });
      return failure(tool, startedAt, "capability_disabled", `${actionTool.name} is hidden because ${actionTool.capability} is disabled.`, "Enable the optional semantic action gate only for a trusted profile, then retry.", {
        evidence: {
          automationProfile: resolveAutomationProfile(this.env),
          enableEnv: actionTool.enableEnv,
          defaultVisible: actionTool.defaultVisible,
          explicitEnvOnly,
          profileGateable,
          profileGateProfiles,
          budget,
          plannedSteps,
          plannedScreenshots,
          plannedStepResults,
          policyClassification,
          planSummary: blockedPlanSummary,
          auditSummary,
          recoverySummary,
          executionSummary
        }
      });
    }
    const planInput = {
      resolve: resolveArgs,
      action: {
        type: actionType,
        ...(["setValue", "select"].includes(actionType) ? { value: actionArgs.value } : {}),
        direction: asString(actionArgs.direction, "down"),
        amount: asNumber(actionArgs.amount, 3),
        timeoutMs: actionArgs.timeoutMs ?? null
      },
      verify: {
        preview: verifyArgs.preview === true,
        screenshot: verifyArgs.screenshot === true,
        includeScreenshotPixels: verifyArgs.includeScreenshotPixels === true,
        expected: expectedVerification
      },
      budget,
      policyClassification,
      plannedStepResults
    };
    const currentPlanId = planId(planInput);
    const automationPlanDiff = (
      status: "baseline" | "matched" | "changed",
      reason: "dryRun" | "expectedPlanId" | "idempotencyKey",
      options: {
        previousPlanId?: string | null;
        sourceAuditId?: string | null;
        nextInputPath?: "expectedPlanId" | "idempotencyKey";
        nextInputValue?: string | null;
        nextInputFeasible?: boolean;
        expectedPlanRefreshRequired?: boolean;
        idempotencyBindingAffected?: boolean;
      } = {}
    ): JsonObject => planDiffEvidence({
      status,
      toolName: tool.name,
      currentPlanId,
      expectedPlanId: expectedPlanId || null,
      idempotencyKey,
      plannedTools: plannedStepResults.map((step) => step.tool),
      planInputFields: Object.keys(planInput),
      reason,
      ...options
    });
    const planAccepted = expectedPlanId.length === 0 || expectedPlanId === currentPlanId;
    const readyPlanSummary = automationPlanSummary(planSummary, "ready", {
      readyToRun: true,
      willExecute: !dryRun,
      recommendedAction: dryRun ? "submit-plan" : "execute"
    });
    const readyRecoverySummary = automationRecoverySummary(dryRun ? "submit-plan" : "none", {
      status: dryRun ? "recommended" : "not-needed",
        retryable: dryRun,
        reason: dryRun ? "dryRun" : null,
        nextPlanRequired: false,
        nextInputPath: dryRun ? "expectedPlanId" : null,
        nextInputValue: dryRun ? currentPlanId : null,
        nextInputFeasible: dryRun,
        nextRetryClass: dryRun ? "plan-refresh" : "none"
    });
    if (!planAccepted) {
      const planDiff = automationPlanDiff("changed", "expectedPlanId");
      const blockedPlanSummary = automationPlanSummary(planSummary, "plan-blocked", {
        readyToRun: false,
        blockedReason: "expectedPlanId",
        recommendedAction: "refresh-plan"
      });
      const auditSummary = automationSkippedAuditSummary(auditRequired, "skipped-plan-blocked", "expectedPlanId");
      const recoverySummary = automationRecoverySummary("refresh-plan", {
        reason: "expectedPlanId",
        failedStep: "plan",
        nextPlanRequired: true,
        nextInputPath: "expectedPlanId",
        nextInputValue: currentPlanId,
        nextInputFeasible: true,
        nextRetryClass: "plan-refresh"
      });
      const executionSummary = automationExecutionSummary(plannedSteps, plannedScreenshots, "blocked", {
        failedStep: "plan",
        errorCode: "validation_failed"
      });
      return failure(tool, startedAt, "validation_failed", "automation.step expectedPlanId does not match the current plan.", "Run dryRun again or pass the matching planId for the current arguments.", {
        evidence: {
          automationProfile: resolveAutomationProfile(this.env),
          planId: currentPlanId,
          expectedPlanId,
          planAccepted: false,
          budget,
          plannedSteps,
          plannedScreenshots,
          plannedStepResults,
          policyClassification,
          planDiff,
          planSummary: blockedPlanSummary,
          auditSummary,
          recoverySummary,
          executionSummary
        }
      });
    }
    if (!dryRun && stepReplayKey.length > 0) {
      const replay = this.completedIdempotencyKeys.get(stepReplayKey);
      if (replay) {
        if (replay.planId !== currentPlanId) {
          const planDiff = automationPlanDiff("changed", "idempotencyKey", {
            previousPlanId: replay.planId,
            sourceAuditId: replay.sourceAuditId ?? null,
            nextInputPath: "idempotencyKey",
            nextInputValue: null,
            nextInputFeasible: false,
            expectedPlanRefreshRequired: false,
            idempotencyBindingAffected: true
          });
          const blockedPlanSummary = automationPlanSummary(planSummary, "plan-blocked", {
            readyToRun: false,
            blockedReason: "idempotencyKey",
            recommendedAction: "change-idempotency-key"
          });
          const auditSummary = automationSkippedAuditSummary(auditRequired, "skipped-plan-blocked", "idempotencyKey", false);
          const recoverySummary = automationRecoverySummary("change-idempotency-key", {
            reason: "idempotencyKey",
            failedStep: "plan",
            nextPlanRequired: true,
            nextInputPath: "idempotencyKey",
            nextInputValue: null,
            nextInputFeasible: false,
            nextRetryClass: "idempotency-refresh"
          });
          const executionSummary = automationExecutionSummary(plannedSteps, plannedScreenshots, "blocked", {
            failedStep: "plan",
            errorCode: "validation_failed"
          });
          return failure(tool, startedAt, "validation_failed", "automation.step idempotencyKey is already bound to a different plan.", "Reuse the key only with the same planId, or provide a new idempotencyKey for the changed arguments.", {
            evidence: {
              automationProfile: resolveAutomationProfile(this.env),
              replay: false,
              idempotencyKey,
              planId: currentPlanId,
              previousPlanId: replay.planId,
              ...(replay.sourceAuditId ? { sourceAuditId: replay.sourceAuditId } : {}),
              expectedPlanId: expectedPlanId || null,
              planAccepted,
              budget,
              plannedSteps,
              plannedScreenshots,
              plannedStepResults,
              policyClassification,
              planDiff,
              planSummary: blockedPlanSummary,
              auditSummary,
              recoverySummary,
              executionSummary,
              auditRequired: false
            }
          });
        }
        const replayPlanSummary = automationPlanSummary(planSummary, "replay", {
          readyToRun: true,
          willExecute: false,
          recommendedAction: "use-replay"
        });
        const auditSummary = automationAuditSummary(auditRequired, "replay-not-written", {
          required: false,
          reason: "idempotency-replay"
        });
        const recoverySummary = automationRecoverySummary("use-replay", {
          status: "not-needed",
          retryable: false,
          reason: "idempotency-replay",
          nextPlanRequired: false,
          nextRetryClass: "none"
        });
        const executionSummary = automationExecutionSummary(plannedSteps, plannedScreenshots, "replay", {
          stepsRun: 0
        });
        return success(tool, startedAt, {
          ...replay.data,
          planSummary: replayPlanSummary,
          auditSummary,
          recoverySummary,
          executionSummary,
          replay: true,
          ...(replay.sourceAuditId ? { sourceAuditId: replay.sourceAuditId } : {}),
          idempotencyKey
        }, {
          provider: "automation",
          evidence: {
            automationProfile: resolveAutomationProfile(this.env),
            replay: true,
            ...(replay.sourceAuditId ? { sourceAuditId: replay.sourceAuditId } : {}),
            idempotencyKey,
            planId: currentPlanId,
            expectedPlanId: expectedPlanId || null,
            planAccepted,
            planSummary: replayPlanSummary,
            auditSummary,
            recoverySummary,
            executionSummary,
            auditRequired: false
          }
        });
      }
    }
    if (dryRun) {
      const planDiff = automationPlanDiff(expectedPlanId.length > 0 ? "matched" : "baseline", "dryRun");
      const auditSummary = automationSkippedAuditSummary(auditRequired, "skipped-dry-run", auditRequired ? "dryRun" : "not-required");
      const executionSummary = automationExecutionSummary(plannedSteps, plannedScreenshots, "dry-run");
      return success(tool, startedAt, {
        dryRun: true,
        planId: currentPlanId,
        expectedPlanId: expectedPlanId || null,
        planAccepted,
        idempotencyKey: idempotencyKey || null,
        goal,
        actionResult: null,
        verification: {},
        verificationStatus: hasExpectedVerification ? "not-run" : "not-requested",
        verificationChecks: [],
        planSummary: readyPlanSummary,
        auditSummary,
        recoverySummary: readyRecoverySummary,
        executionSummary,
        policyClassification,
        sideEffects,
        budget,
        plannedSteps,
        plannedScreenshots,
        plannedStepResults,
        planDiff,
        stepResults: [],
        auditRequired
      }, {
        provider: "automation",
        evidence: {
          automationProfile: resolveAutomationProfile(this.env),
          dryRun: true,
          planId: currentPlanId,
          expectedPlanId: expectedPlanId || null,
          planAccepted,
          idempotencyKey: idempotencyKey || null,
          serial: true,
          route: null,
          planSummary: readyPlanSummary,
          auditSummary,
          recoverySummary: readyRecoverySummary,
          executionSummary,
          policyClassification,
          sideEffects,
          budget,
          plannedSteps,
          plannedScreenshots,
          plannedStepResults,
          planDiff,
          verificationStatus: hasExpectedVerification ? "not-run" : "not-requested",
          verificationChecks: [],
          auditRequired
        }
      });
    }
    const stepResults: JsonObject[] = [];
    let lastStepIndex = -1;
    const appendStep = (index: number, stepTool: string, result: ToolResult): void => {
      lastStepIndex = index;
      stepResults.push({
        index,
        tool: stepTool,
        ok: result.ok,
        durationMs: result.durationMs,
        traceId: result.traceId,
        errorCode: result.error?.code ?? null
      });
    };
    const writeStepAudit = async (outcome: "success" | "failure", extra: JsonObject = {}): Promise<JsonObject> => {
      if (!auditRequired) {
        return {};
      }
      const auditId = `audit_${randomUUID()}`;
      return writeAuditRecord(this.env, {
        auditId,
        action: tool.name,
        capability: tool.capability,
        profile: resolveAutomationProfile(this.env),
        reason,
        summary: {
          outcome,
          goal,
          planId: currentPlanId,
          expectedPlanId: expectedPlanId || null,
          planAccepted,
          idempotencyKey: idempotencyKey || null,
          planSummary: readyPlanSummary,
          policyClassification,
          actionType,
          sideEffects,
          auditRequired,
          recoverySummary: asObject(extra.recoverySummary),
          executionSummary: asObject(extra.executionSummary),
          auditSummary: automationAuditSummary(auditRequired, "written", {
            willWrite: true,
            written: true,
            reason: outcome,
            outcome,
            audit: { auditId }
          }),
          budget,
          plannedSteps,
          plannedScreenshots,
          route: extra.route ?? null,
          targetId: extra.targetId ?? null,
          actionEligible: extra.actionEligible ?? null,
          actionPreflight: extra.actionPreflight ?? null,
          verificationStatus: extra.verificationStatus ?? null,
          verificationCheckCount: extra.verificationCheckCount ?? 0,
          verificationFailedCount: extra.verificationFailedCount ?? 0,
          verificationFailedCheckNames: extra.verificationFailedCheckNames ?? [],
          verificationChecks: extra.verificationChecks ?? [],
          stepsRun: stepResults.length,
          stepResults,
          stoppedAt: extra.stoppedAt ?? null,
          errorCode: extra.errorCode ?? null,
          verification: extra.verification ?? {}
        }
      });
    };
    const stop = async (index: number, result: ToolResult, message: string, extra: JsonObject = {}): Promise<ToolResult> => {
      const stoppedTargetId = typeof extra.targetId === "string"
        ? extra.targetId
        : typeof result.data?.targetId === "string"
          ? result.data.targetId
          : null;
      const failedStep = stepResults.find((step) => step.index === index);
      const failedStepTool = asString(failedStep?.tool);
      const errorCode = result.error?.code ?? "validation_failed";
      const failedCheckNames = Array.isArray(extra.verificationFailedCheckNames)
        ? extra.verificationFailedCheckNames.filter((name): name is string => typeof name === "string")
        : [];
      const retryDelayMs = retryDelayMsFromEvidence(result.evidence);
      const providerRecovery = errorCode === "provider_unavailable";
      const waitRecovery = errorCode === "budget_exceeded" && retryDelayMs !== null;
      const targetRefinementRecovery = errorCode === "target_not_found" || errorCode === "stale_target";
      const targetRecovery = errorCode === "intrusive_fallback_required" || targetRefinementRecovery;
      const verificationRecovery = errorCode === "verification_failed";
      const providerDiagnosticHint = providerRecovery
        ? providerHealthRecoveryHint(result.provider, failedStepTool, asString(resolveArgs.kind))
        : {};
      const targetInputPaths = targetRefinementRecovery
        ? targetRefinementInputPaths(asString(resolveArgs.kind))
        : ["setValue", "select"].includes(actionType)
          ? [...targetRefinementInputPaths(asString(resolveArgs.kind)), "action.value"]
        : ["resolve.kind", "resolve.query", "action.type"];
      const verificationInputPaths = failedCheckNames.map((name) => `verify.expected.${name}`);
      const verificationInputPath = verificationInputPaths.length === 1 ? verificationInputPaths[0] : "verify.expected";
      const recoveryAction: AutomationRecoveryAction = verificationRecovery
        ? "refine-verification"
        : targetRecovery
          ? "refine-target"
          : waitRecovery
            ? "wait-and-retry"
            : "inspect-step-results";
      const recoverySummary = Object.keys(asObject(extra.recoverySummary)).length > 0
        ? asObject(extra.recoverySummary)
        : automationRecoverySummary(
          recoveryAction,
          {
            reason: errorCode,
            failedStep: failedStepTool || null,
            failedCheckNames,
            nextPlanRequired: false,
            nextInputPath: verificationRecovery
              ? verificationInputPath
              : targetRecovery
                ? "resolve.query"
                : null,
            nextInputPaths: verificationRecovery
              ? verificationInputPaths
              : targetRecovery || providerRecovery
                ? targetInputPaths
                : waitRecovery
                  ? ["budget.maxScreenshots"]
                  : [],
            nextInputValue: null,
            nextInputFeasible: false,
            nextRetryClass: automationFailureRetryClass(recoveryAction, errorCode),
            retryDelayMs,
            retryBudgetHint: waitRecovery ? "screenshot.throttle" : null,
            ...providerDiagnosticHint
          }
        );
      const executionSummary = automationExecutionSummary(plannedSteps, plannedScreenshots, "stopped", {
        stepsRun: stepResults.length,
        stoppedAt: index,
        failedStep: failedStepTool || null,
        failedTraceId: result.traceId,
        errorCode,
        lastStep: failedStepTool || null
      });
      const audit = await writeStepAudit("failure", {
        targetId: stoppedTargetId,
        route: extra.route ?? null,
        actionEligible: extra.actionEligible ?? null,
        actionPreflight: extra.actionPreflight ?? null,
        verificationStatus: extra.verificationStatus ?? null,
        verificationCheckCount: extra.verificationCheckCount ?? 0,
        verificationFailedCount: extra.verificationFailedCount ?? 0,
        verificationFailedCheckNames: extra.verificationFailedCheckNames ?? [],
        verificationChecks: extra.verificationChecks ?? [],
        stoppedAt: index,
        errorCode: result.error?.code ?? "validation_failed",
        verification: extra.verification ?? {},
        recoverySummary,
        executionSummary
      });
      const auditSummary = auditRequired
        ? automationAuditSummary(auditRequired, "written", {
          willWrite: true,
          written: true,
          reason: "failure",
          outcome: "failure",
          audit
        })
        : automationAuditSummary(auditRequired, "not-required", {
          required: false,
          reason: "not-required",
          outcome: "failure"
        });
      return failure(tool, startedAt, result.error?.code ?? "validation_failed", message, "Inspect stepResults, refine the target or provider configuration, then retry.", {
        provider: result.provider,
        evidence: {
          automationProfile: resolveAutomationProfile(this.env),
          stepResults,
          stoppedAt: index,
          failedTraceId: result.traceId,
          planSummary: readyPlanSummary,
          policyClassification,
          sideEffects,
          planId: currentPlanId,
          expectedPlanId: expectedPlanId || null,
          planAccepted,
          idempotencyKey: idempotencyKey || null,
          budget,
          plannedSteps,
          plannedScreenshots,
          auditRequired,
          auditSummary,
          recoverySummary,
          executionSummary,
          ...(stoppedTargetId ? { targetId: stoppedTargetId } : {}),
          ...(typeof extra.route === "string" ? { route: extra.route } : {}),
          ...(extra.resolvedTarget ? { resolvedTarget: extra.resolvedTarget } : {}),
          ...(typeof extra.actionEligible === "boolean" ? { actionEligible: extra.actionEligible } : {}),
          ...(typeof extra.actionPreflight === "string" ? { actionPreflight: extra.actionPreflight } : {}),
          ...(typeof extra.verificationStatus === "string" ? { verificationStatus: extra.verificationStatus } : {}),
          ...(typeof extra.verificationCheckCount === "number" ? { verificationCheckCount: extra.verificationCheckCount } : {}),
          ...(typeof extra.verificationFailedCount === "number" ? { verificationFailedCount: extra.verificationFailedCount } : {}),
          ...(Array.isArray(extra.verificationFailedCheckNames) ? { verificationFailedCheckNames: extra.verificationFailedCheckNames } : {}),
          ...(Array.isArray(extra.verificationChecks) ? { verificationChecks: extra.verificationChecks } : {}),
          ...audit
        }
      });
    };

    const resolveResult = await this.targetResolve(resolveTool, nowMs(), resolveArgs);
    appendStep(0, "target.resolve", resolveResult);
    if (!resolveResult.ok) {
      return stop(0, resolveResult, "automation.step stopped while resolving the target.");
    }

    const targetId = asString(resolveResult.data?.targetId);
    const resolvedTarget = {
      targetId,
      route: resolveResult.data?.route ?? null,
      bounds: resolveResult.data?.bounds ?? null,
      confidence: resolveResult.data?.confidence ?? null,
      stalenessMs: resolveResult.data?.stalenessMs ?? null,
      actionEligible: resolveResult.data?.actionEligible ?? null
    };

    let nextIndex = 1;
    let actionResult: JsonObject | null = null;
    if (actionType === "preview") {
      const preview = this.targetPreview(previewTool, nowMs(), { targetId, includeScreenshot: false });
      appendStep(nextIndex, "target.preview", preview);
      if (!preview.ok) {
        return stop(nextIndex, preview, "automation.step stopped while previewing the target.");
      }
      actionResult = {
        type: "preview",
        provider: preview.provider,
        targetId,
        bounds: preview.data?.bounds ?? null,
        captureReliable: asObject(preview.data?.providerEvidence).captureReliable ?? null
      };
      nextIndex += 1;
    } else if (actionType === "click") {
      if (resolvedTarget.actionEligible === false) {
        const blocked = failure(clickTool, nowMs(), "intrusive_fallback_required", "Resolved target is not eligible for low-impact click.", "Resolve a semantic UIA, DOM, or Maa target with actionEligible=true, or run preview-only verification.", {
          provider: "action-router",
          evidence: {
            targetId,
            route: resolvedTarget.route,
            actionEligible: false,
            preflight: "actionEligibility"
          }
        });
        appendStep(nextIndex, "action.click", blocked);
        return stop(nextIndex, blocked, "automation.step stopped before clicking because the resolved target is not action eligible.", {
          targetId,
          route: resolvedTarget.route,
          resolvedTarget,
          actionEligible: false,
          actionPreflight: "actionEligibility"
        });
      }
      const click = await this.actionClick(clickTool, nowMs(), { targetId, timeoutMs: actionArgs.timeoutMs });
      appendStep(nextIndex, "action.click", click);
      if (!click.ok) {
        return stop(nextIndex, click, "automation.step stopped while clicking the target.");
      }
      actionResult = {
        type: "click",
        provider: click.provider,
        route: click.data?.route ?? null,
        targetId,
        pointerMoved: click.evidence.pointerMoved ?? null,
        pointerClicked: click.evidence.pointerClicked ?? asObject(click.data?.action).pointerClicked ?? null,
        foregroundChanged: click.evidence.foregroundChanged ?? null
      };
      nextIndex += 1;
    } else if (actionType === "scroll") {
      if (resolvedTarget.actionEligible === false) {
        const blocked = failure(scrollTool, nowMs(), "intrusive_fallback_required", "Resolved target is not eligible for low-impact scroll.", "Resolve a semantic UIA, DOM, or Maa target with actionEligible=true, or run preview-only verification.", {
          provider: "action-router",
          evidence: {
            targetId,
            route: resolvedTarget.route,
            actionEligible: false,
            preflight: "actionEligibility"
          }
        });
        appendStep(nextIndex, "action.scroll", blocked);
        return stop(nextIndex, blocked, "automation.step stopped before scrolling because the resolved target is not action eligible.", {
          targetId,
          route: resolvedTarget.route,
          resolvedTarget,
          actionEligible: false,
          actionPreflight: "actionEligibility"
        });
      }
      const scroll = await this.actionScroll(scrollTool, nowMs(), {
        targetId,
        direction: asString(actionArgs.direction, "down"),
        amount: asNumber(actionArgs.amount, 3),
        timeoutMs: actionArgs.timeoutMs
      });
      appendStep(nextIndex, "action.scroll", scroll);
      if (!scroll.ok) {
        return stop(nextIndex, scroll, "automation.step stopped while scrolling the target.");
      }
      actionResult = {
        type: "scroll",
        provider: scroll.provider,
        route: scroll.data?.route ?? null,
        direction: asString(actionArgs.direction, "down"),
        amount: asNumber(actionArgs.amount, 3),
        targetId,
        pointerMoved: scroll.evidence.pointerMoved ?? null,
        foregroundChanged: scroll.evidence.foregroundChanged ?? null
      };
      nextIndex += 1;
    } else if (actionType === "setValue") {
      if (resolvedTarget.actionEligible === false) {
        const blocked = failure(setValueTool, nowMs(), "intrusive_fallback_required", "Resolved target is not eligible for low-impact setValue.", "Resolve a semantic UIA or DOM target with actionEligible=true, or run preview-only verification.", {
          provider: "action-router",
          evidence: {
            targetId,
            route: resolvedTarget.route,
            actionEligible: false,
            preflight: "actionEligibility"
          }
        });
        appendStep(nextIndex, "action.setValue", blocked);
        return stop(nextIndex, blocked, "automation.step stopped before setting a value because the resolved target is not action eligible.", {
          targetId,
          route: resolvedTarget.route,
          resolvedTarget,
          actionEligible: false,
          actionPreflight: "actionEligibility"
        });
      }
      const setValue = await this.actionSetValue(setValueTool, nowMs(), {
        targetId,
        value: actionArgs.value,
        timeoutMs: actionArgs.timeoutMs
      });
      appendStep(nextIndex, "action.setValue", setValue);
      if (!setValue.ok) {
        return stop(nextIndex, setValue, "automation.step stopped while setting the target value.");
      }
      actionResult = {
        type: "setValue",
        provider: setValue.provider,
        route: setValue.data?.route ?? null,
        targetId,
        valueLength: setValue.data?.valueLength ?? setValue.evidence.valueLength ?? null,
        pointerMoved: setValue.evidence.pointerMoved ?? null,
        foregroundChanged: setValue.evidence.foregroundChanged ?? null,
        bounds: asObject(setValue.data?.action).bounds ?? null
      };
      nextIndex += 1;
    } else {
      if (resolvedTarget.actionEligible === false) {
        const blocked = failure(selectTool, nowMs(), "intrusive_fallback_required", "Resolved target is not eligible for low-impact select.", "Resolve a semantic UIA or DOM target with actionEligible=true, or run preview-only verification.", {
          provider: "action-router",
          evidence: {
            targetId,
            route: resolvedTarget.route,
            actionEligible: false,
            preflight: "actionEligibility"
          }
        });
        appendStep(nextIndex, "action.select", blocked);
        return stop(nextIndex, blocked, "automation.step stopped before selecting a value because the resolved target is not action eligible.", {
          targetId,
          route: resolvedTarget.route,
          resolvedTarget,
          actionEligible: false,
          actionPreflight: "actionEligibility"
        });
      }
      const select = await this.actionSelect(selectTool, nowMs(), {
        targetId,
        value: actionArgs.value,
        timeoutMs: actionArgs.timeoutMs
      });
      appendStep(nextIndex, "action.select", select);
      if (!select.ok) {
        return stop(nextIndex, select, "automation.step stopped while selecting the target value.");
      }
      actionResult = {
        type: "select",
        provider: select.provider,
        route: select.data?.route ?? null,
        targetId,
        valueLength: select.data?.valueLength ?? select.evidence.valueLength ?? null,
        pointerMoved: select.evidence.pointerMoved ?? null,
        foregroundChanged: select.evidence.foregroundChanged ?? null,
        bounds: asObject(select.data?.action).bounds ?? null
      };
      nextIndex += 1;
    }

    const verification: JsonObject = {};
    if (verifyArgs.preview === true && actionType !== "preview") {
      const preview = this.targetPreview(previewTool, nowMs(), { targetId, includeScreenshot: false });
      appendStep(nextIndex, "target.preview", preview);
      if (!preview.ok) {
        return stop(nextIndex, preview, "automation.step stopped during preview verification.");
      }
      verification.preview = {
        provider: preview.provider,
        bounds: preview.data?.bounds ?? null,
        captureReliable: asObject(preview.data?.providerEvidence).captureReliable ?? null
      };
      nextIndex += 1;
    }

    if (verifyArgs.screenshot === true) {
      const resolvedTargetForCapture = this.resolvedTargets.get(targetId);
      const screenshot = await this.screenshotCapture(screenshotTool, nowMs(), {
        targetId,
        windowHandleHash: asString(resolvedTargetForCapture?.windowHandleHash),
        includePixels: verifyArgs.includeScreenshotPixels === true,
        reason
      });
      appendStep(nextIndex, "screenshot.capture", screenshot);
      if (!screenshot.ok) {
        return stop(nextIndex, screenshot, "automation.step stopped during screenshot verification.");
      }
      verification.screenshot = {
        provider: screenshot.provider,
        artifactRef: screenshot.data?.artifactRef ?? null,
        bytes: screenshot.data?.bytes ?? null,
        captureReliable: screenshot.data?.captureReliable ?? null,
        fallbackRequired: screenshot.data?.fallbackRequired ?? null
      };
    }

    const verificationEvaluation = evaluateAutomationVerification({
      expected: expectedVerification,
      resolvedTarget,
      verification,
      actionType,
      actionResult
    });
    verification.status = verificationEvaluation.status;
    verification.checks = verificationEvaluation.checks;
    verification.checkCount = verificationEvaluation.checkCount;
    verification.failedCount = verificationEvaluation.failedCount;
    verification.failedCheckNames = verificationEvaluation.failedCheckNames;
    if (hasExpectedVerification) {
      appendStep(nextIndex, "automation.verify", verificationEvaluation.status === "failed"
        ? failure(tool, nowMs(), "verification_failed", "automation.step verification expectations were not met.", "Inspect verificationChecks, refine verify.expected, or resolve a target that satisfies the expected state.", {
          provider: "automation",
          evidence: {
            targetId,
            route: resolvedTarget.route,
            verificationStatus: verificationEvaluation.status,
            verificationCheckCount: verificationEvaluation.checkCount,
            verificationFailedCount: verificationEvaluation.failedCount,
            verificationFailedCheckNames: verificationEvaluation.failedCheckNames,
            verificationChecks: verificationEvaluation.checks
          }
        })
        : success(tool, nowMs(), {
          targetId,
          route: resolvedTarget.route,
          verificationStatus: verificationEvaluation.status,
          verificationCheckCount: verificationEvaluation.checkCount,
          verificationFailedCount: verificationEvaluation.failedCount,
          verificationFailedCheckNames: verificationEvaluation.failedCheckNames,
          verificationChecks: verificationEvaluation.checks
        }, {
          provider: "automation",
          evidence: {
            targetId,
            route: resolvedTarget.route,
            verificationStatus: verificationEvaluation.status,
            verificationCheckCount: verificationEvaluation.checkCount,
            verificationFailedCount: verificationEvaluation.failedCount,
            verificationFailedCheckNames: verificationEvaluation.failedCheckNames,
            verificationChecks: verificationEvaluation.checks
          }
        }));
      nextIndex += 1;
    }
    if (verificationEvaluation.status === "failed") {
      return stop(lastStepIndex, failure(tool, nowMs(), "verification_failed", "automation.step verification expectations were not met.", "Inspect verificationChecks, refine verify.expected, or resolve a target that satisfies the expected state.", {
        provider: "automation",
        evidence: {
          targetId,
          route: resolvedTarget.route,
          verificationStatus: verificationEvaluation.status,
          verificationCheckCount: verificationEvaluation.checkCount,
          verificationFailedCount: verificationEvaluation.failedCount,
          verificationFailedCheckNames: verificationEvaluation.failedCheckNames,
          verificationChecks: verificationEvaluation.checks
        }
      }), "automation.step stopped because verification expectations were not met.", {
        targetId,
        route: resolvedTarget.route,
        resolvedTarget,
        verification,
        verificationStatus: verificationEvaluation.status,
        verificationCheckCount: verificationEvaluation.checkCount,
        verificationFailedCount: verificationEvaluation.failedCount,
        verificationFailedCheckNames: verificationEvaluation.failedCheckNames,
        verificationChecks: verificationEvaluation.checks
      });
    }

    const recoverySummary = automationRecoverySummary("none", {
      status: "not-needed",
      retryable: false,
      nextPlanRequired: false,
      nextRetryClass: "none"
    });
    const lastStep = stepResults[stepResults.length - 1];
    const executionSummary = automationExecutionSummary(plannedSteps, plannedScreenshots, "completed", {
      stepsRun: stepResults.length,
      lastStep: asString(lastStep?.tool)
    });
    const audit = await writeStepAudit("success", {
      targetId,
      route: resolvedTarget.route,
      verification,
      verificationStatus: verificationEvaluation.status,
      verificationCheckCount: verificationEvaluation.checkCount,
      verificationFailedCount: verificationEvaluation.failedCount,
      verificationFailedCheckNames: verificationEvaluation.failedCheckNames,
      verificationChecks: verificationEvaluation.checks,
      recoverySummary,
      executionSummary
    });
    const auditSummary = auditRequired
      ? automationAuditSummary(auditRequired, "written", {
        willWrite: true,
        written: true,
        reason: "success",
        outcome: "success",
        audit
      })
      : automationAuditSummary(auditRequired, "not-required", {
        required: false,
        reason: "not-required",
        outcome: "success"
      });
    const data = {
      goal,
      planId: currentPlanId,
      expectedPlanId: expectedPlanId || null,
      planAccepted,
      idempotencyKey: idempotencyKey || null,
      resolvedTarget,
      actionResult,
      verification,
      verificationStatus: verificationEvaluation.status,
      verificationCheckCount: verificationEvaluation.checkCount,
      verificationFailedCount: verificationEvaluation.failedCount,
      verificationFailedCheckNames: verificationEvaluation.failedCheckNames,
      verificationChecks: verificationEvaluation.checks,
      planSummary: readyPlanSummary,
      auditSummary,
      recoverySummary,
      executionSummary,
      policyClassification,
      sideEffects,
      budget,
      plannedSteps,
      plannedScreenshots,
      plannedStepResults,
      stepResults,
      auditRequired,
      ...(audit.auditId ? { auditId: audit.auditId } : {})
    };
    if (stepReplayKey.length > 0) {
      this.rememberCompletedIdempotencyRecord(stepReplayKey, {
        planId: currentPlanId,
        data,
        sourceAuditId: asString(audit.auditId)
      });
    }

    return success(tool, startedAt, data, {
      provider: "automation",
      evidence: {
        automationProfile: resolveAutomationProfile(this.env),
        serial: true,
        stepsRun: stepResults.length,
        route: resolvedTarget.route,
        planId: currentPlanId,
        expectedPlanId: expectedPlanId || null,
        planAccepted,
        idempotencyKey: idempotencyKey || null,
        planSummary: readyPlanSummary,
        auditSummary,
        recoverySummary,
        executionSummary,
        policyClassification,
        sideEffects,
        budget,
        plannedSteps,
        plannedScreenshots,
        verificationStatus: verificationEvaluation.status,
        verificationCheckCount: verificationEvaluation.checkCount,
        verificationFailedCount: verificationEvaluation.failedCount,
        verificationFailedCheckNames: verificationEvaluation.failedCheckNames,
        verificationChecks: verificationEvaluation.checks,
        auditRequired,
        ...audit
      }
    });
  }

  private async targetResolve(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const kind = asString(args.kind);
    const query = asObject(args.query);

    if (kind === "point") {
      const x = asNumber(query.x, Number.NaN);
      const y = asNumber(query.y, Number.NaN);
      const guard = asObject(args.guardBounds);
      const left = asNumber(guard.left, Number.NaN);
      const top = asNumber(guard.top, Number.NaN);
      const width = asNumber(guard.width, Number.NaN);
      const height = asNumber(guard.height, Number.NaN);
      if (![x, y, left, top, width, height].every(Number.isFinite)) {
        return failure(tool, startedAt, "validation_failed", "Point targets require query.x/query.y and guardBounds.", "Provide explicit point coordinates and a guardBounds rectangle.");
      }
      const inside = x >= left && y >= top && x <= left + width && y <= top + height;
      if (!inside) {
        return failure(tool, startedAt, "validation_failed", "Point target is outside guardBounds.", "Choose a point inside the guarded target bounds.");
      }
      const targetId = `point:${Math.round(x)}:${Math.round(y)}:${randomUUID()}`;
      return success(tool, startedAt, {
        targetId,
        route: "guarded-point",
        bounds: { left: x, top: y, width: 1, height: 1 },
        confidence: 1,
        stalenessMs: 0,
        revalidationToken: randomUUID(),
        actionEligible: false,
        targetWindowEvidence: { captureReliable: false, reason: "Coordinate targets require intrusive pointer capability for action." }
      }, {
        provider: "point-guard",
        evidence: { guardBounds: guard }
      });
    }

    if (kind === "window-region") {
      const bounds = asObject(args.bounds);
      for (const field of ["left", "top", "width", "height"]) {
        if (!Number.isFinite(asNumber(bounds[field], Number.NaN))) {
          return failure(tool, startedAt, "validation_failed", "window-region targets require bounds.", "Provide left, top, width, and height.");
        }
      }
      if (args.provider === "maa" || query.provider === "maa" || query.windowTitle || query.windowName || query.title || query.className) {
        try {
          const target = await resolveMaaWindowRegion({ ...query, bounds }, this.env);
          this.rememberTarget(target);
          return success(tool, startedAt, {
            targetId: target.targetId,
            route: target.route,
            bounds: target.bounds ?? bounds,
            confidence: target.confidence ?? 1,
            stalenessMs: target.stalenessMs ?? 0,
            revalidationToken: randomUUID(),
            actionEligible: isMaaLowImpactActionEnabled(this.env),
            targetWindowEvidence: {
              captureReliable: target.captureReliable === true,
              provider: "maa",
              windowTitle: target.windowTitle ?? null,
              className: target.className ?? null
            },
            maa: {
              route: target.route,
              mode: target.mode,
              windowTitle: target.windowTitle ?? null,
              className: target.className ?? null
            }
          }, {
            provider: "maa",
            evidence: {
              route: target.route,
              mode: target.mode ?? "unknown",
              rawHandleRedacted: true
            }
          });
        } catch (error) {
          const code = providerErrorCode(error, "provider_unavailable");
          return failure(tool, startedAt, code, error instanceof Error ? error.message : String(error), "Use a current window title/className, enable Maa mock for smoke, or fall back to a preview-only region target.", {
            provider: "maa",
            evidence: { rawHandleRedacted: true, ...providerErrorEvidence(error) }
          });
        }
      }
      const targetId = `region:${randomUUID()}`;
      return success(tool, startedAt, {
        targetId,
        route: "window-region",
        bounds,
        confidence: 1,
        stalenessMs: 0,
        revalidationToken: randomUUID(),
        actionEligible: false,
        targetWindowEvidence: { captureReliable: false, reason: "Region targets are preview-only unless a semantic provider revalidates them." }
      }, {
        provider: "region-guard",
        evidence: { bounds }
      });
    }

    if (kind === "dom") {
      if (!isDomProviderEnabled(this.env)) {
        return failure(tool, startedAt, "provider_unavailable", "DOM provider is disabled.", "Set WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER=1 and WINDOWS_CONTROL_MCP_CDP_ENDPOINT for a trusted profile.", {
          provider: "dom",
          evidence: { query, automationProfile: resolveAutomationProfile(this.env) }
        });
      }
      try {
        const target = await domFind(this.env, query);
        this.rememberTarget(target);
        return success(tool, startedAt, {
          targetId: target.targetId,
          route: "dom",
          bounds: target.bounds ?? null,
          confidence: 0.95,
          stalenessMs: 0,
          revalidationToken: randomUUID(),
          actionEligible: true,
          targetWindowEvidence: {
            captureReliable: true,
            provider: "dom",
            page: target.page
          },
          dom: target
        }, {
          provider: "dom",
          evidence: { query, endpointConfigured: true }
        });
      } catch (error) {
        const code = providerErrorCode(error, "target_not_found");
        return failure(tool, startedAt, code, error instanceof Error ? error.message : String(error), "Check provider.health for DOM/CDP status, then refine selector/text/role or add pageId/pageUrl/pageTitle.", {
          provider: "dom",
          evidence: {
            query,
            ...providerErrorEvidence(error)
          }
        });
      }
    }

    if (kind === "uia") {
      if (!this.hasUiaSelector(query)) {
        return failure(tool, startedAt, "validation_failed", "UIA targets require name, automationId, controlType, or className.", "Provide a bounded UIA selector; use windowHandleHash only to scope an otherwise specific query.", {
          provider: "windows-host",
          evidence: { query }
        });
      }
      try {
        const host = await hostUiaFind(query, asNumber(args.timeoutMs, 800), this.env);
        const target = this.normalizeUiaTarget(asObject(host.target), query);
        const scopedWindowHandleHash = asString(target.windowHandleHash) || asString(query.windowHandleHash);
        const captureReliable = scopedWindowHandleHash.length > 0;
        this.rememberTarget(target);
        return success(tool, startedAt, {
          targetId: target.targetId,
          route: "uia",
          bounds: target.bounds ?? null,
          confidence: 0.9,
          stalenessMs: 0,
          revalidationToken: randomUUID(),
          actionEligible: this.uiaClickEligible(target),
          targetWindowEvidence: {
            captureReliable,
            provider: "windows-host",
            windowHandleHash: scopedWindowHandleHash || null,
            targetScope: target.targetScope ?? (captureReliable ? "window" : "foreground-or-root"),
            rootScope: target.rootScope ?? null
          },
          uia: target
        }, {
          provider: "windows-host",
          evidence: {
            route: "uia",
            mode: host.mode ?? "exec-probe",
            latencyMs: host.latencyMs ?? null,
            query,
            ...hostStatusEvidence(host)
          }
        });
      } catch (error) {
        const code = providerErrorCode(error, "provider_unavailable");
        return failure(tool, startedAt, code, error instanceof Error ? error.message : String(error), "Check provider.health for Windows Host status, then refine name/automationId/controlType/className.", {
          provider: "windows-host",
          evidence: { query, ...hostErrorEvidence(error) }
        });
      }
    }

    if (kind === "text" || kind === "image") {
      try {
        const target = kind === "text"
          ? await resolveMaaText(query, this.env)
          : await resolveMaaImage(query, this.env);
        this.rememberTarget(target);
        return success(tool, startedAt, {
          targetId: target.targetId,
          route: target.route,
          bounds: target.bounds ?? null,
          confidence: target.confidence ?? 0.8,
          stalenessMs: target.stalenessMs ?? 0,
          revalidationToken: randomUUID(),
          actionEligible: isMaaLowImpactActionEnabled(this.env),
          targetWindowEvidence: {
            captureReliable: target.captureReliable === true,
            provider: "maa",
            windowHandleHash: target.windowHandleHash ?? query.windowHandleHash ?? null
          },
          maa: target
        }, {
          provider: "maa",
          evidence: {
            route: target.route,
            mode: target.mode ?? "unknown",
            query
          }
        });
      } catch (error) {
        const code = providerErrorCode(error, "provider_unavailable");
        return failure(tool, startedAt, code, error instanceof Error ? error.message : String(error), "Install/enable Maa provider, configure a Maa controller, or use WINDOWS_CONTROL_MCP_MAA_MOCK=1 for smoke validation.", {
          provider: "maa",
          evidence: { query, ...providerErrorEvidence(error) }
        });
      }
    }

    return failure(tool, startedAt, "validation_failed", `Unsupported target kind: ${kind}`, "Use kind uia, dom, text, image, window-region, or point.");
  }

  private targetPreview(tool: ToolDefinition, startedAt: number, args: JsonObject): ToolResult {
    const targetId = asString(args.targetId);
    if (args.includeScreenshot === true) {
      return failure(tool, startedAt, "validation_failed", "target.preview includeScreenshot is unsupported.", "Use screenshot.capture with targetId or windowHandleHash for screenshot evidence.", {
        provider: "resolver",
        evidence: {
          targetId,
          includeScreenshot: true,
          screenshotArtifactRef: null
        }
      });
    }
    if (targetId.startsWith("dom:")) {
      const target = this.resolvedTargets.get(targetId);
      if (!target) {
        return failure(tool, startedAt, "stale_target", "DOM target preview requires a current resolved target id.", "Call target.resolve kind=dom immediately before target.preview.");
      }
      return success(tool, startedAt, {
        targetId,
        bounds: target.bounds ?? null,
        screenshotArtifactRef: null,
        providerEvidence: { captureReliable: true, captureMethod: "dom", previewOnly: true, page: target.page ?? null }
      }, {
        provider: "dom",
        evidence: { includeScreenshot: args.includeScreenshot === true }
      });
    }
    if (targetId.startsWith("uia:")) {
      const target = this.resolvedTargets.get(targetId);
      if (!target) {
        return failure(tool, startedAt, "stale_target", "UIA target preview requires a current resolved target id.", "Call target.resolve kind=uia immediately before target.preview.");
      }
      const captureReliable = asString(target.windowHandleHash).length > 0;
      return success(tool, startedAt, {
        targetId,
        bounds: target.bounds ?? null,
        screenshotArtifactRef: null,
        providerEvidence: {
          captureReliable,
          captureMethod: "uia",
          previewOnly: true,
          targetScope: target.targetScope ?? (captureReliable ? "window" : "foreground-or-root"),
          supportedPatterns: target.supportedPatterns ?? []
        }
      }, {
        provider: "windows-host",
        evidence: { includeScreenshot: args.includeScreenshot === true }
      });
    }
    if (targetId.startsWith("maa:")) {
      const target = this.resolvedTargets.get(targetId);
      if (!target) {
        return failure(tool, startedAt, "stale_target", "Maa target preview requires a current resolved target id.", "Call target.resolve with a Maa-routed target immediately before target.preview.");
      }
      return success(tool, startedAt, {
        targetId,
        bounds: target.bounds ?? null,
        screenshotArtifactRef: null,
        providerEvidence: {
          captureReliable: target.captureReliable === true,
          captureMethod: target.route ?? "maa",
          previewOnly: true,
          mode: target.mode ?? "unknown",
          rawHandleRedacted: true
        }
      }, {
        provider: "maa",
        evidence: { includeScreenshot: args.includeScreenshot === true, rawHandleRedacted: true }
      });
    }
    if (targetId.startsWith("point:")) {
      const [, x, y] = targetId.split(":");
      return success(tool, startedAt, {
        targetId,
        bounds: { left: Number(x), top: Number(y), width: 1, height: 1 },
        screenshotArtifactRef: null,
        providerEvidence: { captureReliable: false, captureMethod: "none", previewOnly: true }
      }, {
        provider: "point-guard",
        evidence: { includeScreenshot: args.includeScreenshot === true }
      });
    }
    if (targetId.startsWith("region:")) {
      return success(tool, startedAt, {
        targetId,
        bounds: null,
        screenshotArtifactRef: null,
        providerEvidence: { captureReliable: false, captureMethod: "none", previewOnly: true }
      }, {
        provider: "region-guard"
      });
    }
    return failure(tool, startedAt, "target_not_found", "Target preview requires a current resolved target id.", "Call target.resolve immediately before target.preview.");
  }

  private async actionClick(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const targetId = asString(args.targetId);
    if (targetId.startsWith("dom:")) {
      const target = this.resolvedTargets.get(targetId);
      if (!target) {
        return failure(tool, startedAt, "stale_target", "DOM click target was not found in the runtime cache.", "Call target.resolve kind=dom immediately before action.click.", {
          provider: "dom",
          evidence: { targetId }
        });
      }
      try {
        const action = await domClick(this.env, target);
        return success(tool, startedAt, {
          action,
          route: "dom",
          targetId
        }, {
          provider: "dom",
          evidence: { targetId, pointerMoved: false, foregroundChanged: false }
        });
      } catch (error) {
        return failure(tool, startedAt, "provider_unavailable", error instanceof Error ? error.message : String(error), "Check DOM provider health and re-resolve the target before retrying.", {
          provider: "dom",
          evidence: { targetId }
        });
      }
    }
    if (targetId.startsWith("uia:")) {
      const target = this.resolvedTargets.get(targetId);
      if (!target) {
        return failure(tool, startedAt, "stale_target", "UIA click target was not found in the runtime cache.", "Call target.resolve kind=uia immediately before action.click.", {
          provider: "windows-host",
          evidence: { targetId }
        });
      }
      try {
        const action = await hostUiaInvoke(asObject(target.query), asNumber(args.timeoutMs, 800), this.env);
        return success(tool, startedAt, {
          action,
          route: "uia",
          targetId
        }, {
          provider: "windows-host",
          evidence: {
            targetId,
            pattern: action.pattern ?? null,
            pointerMoved: false,
            foregroundChanged: false,
            ...hostStatusEvidence(action)
          }
        });
      } catch (error) {
        const code = providerErrorCode(error, "provider_unavailable");
        return failure(tool, startedAt, code, error instanceof Error ? error.message : String(error), "Re-resolve the UIA target and retry, or use an explicit fallback when only intrusive input remains.", {
          provider: "windows-host",
          evidence: { targetId, ...hostErrorEvidence(error) }
        });
      }
    }
    if (targetId.startsWith("maa:")) {
      const target = this.resolvedTargets.get(targetId);
      if (!target) {
        return failure(tool, startedAt, "stale_target", "Maa click target was not found in the runtime cache.", "Call target.resolve kind=text or kind=image immediately before action.click.", {
          provider: "maa",
          evidence: { targetId }
        });
      }
      if (!isMaaLowImpactActionEnabled(this.env)) {
        return failure(tool, startedAt, "capability_disabled", "Maa low-impact action route is disabled.", "Set WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION=1 only for a trusted profile, then retry.", {
          provider: "maa",
          evidence: { targetId, enableEnv: "WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION", automationProfile: resolveAutomationProfile(this.env) }
        });
      }
      try {
        const action = await maaClick(target, this.env);
        return success(tool, startedAt, {
          action,
          route: "maa",
          targetId
        }, {
          provider: "maa",
          evidence: { targetId, pointerMoved: false, foregroundChanged: false, mode: action.mode ?? "unknown" }
        });
      } catch (error) {
        const code = providerErrorCode(error, "provider_unavailable");
        return failure(tool, startedAt, code, error instanceof Error ? error.message : String(error), "Check Maa provider health and re-resolve the target before retrying.", {
          provider: "maa",
          evidence: { targetId, ...providerErrorEvidence(error) }
        });
      }
    }
    if (targetId.startsWith("point:") || targetId.startsWith("region:")) {
      return failure(tool, startedAt, "intrusive_fallback_required", "This target can only be clicked through an intrusive pointer fallback.", "Use a UIA/DOM semantic target, or explicitly enable pointer fallback in a trusted profile.", {
        provider: "action-router",
        evidence: { targetId, pointerMoved: false }
      });
    }
    return failure(tool, startedAt, "provider_unavailable", "No low-impact click provider is available for this target.", "Resolve a UIA or DOM target with an available provider.", {
      evidence: { targetId }
    });
  }

  private async actionScroll(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const targetId = asString(args.targetId);
    if (targetId.startsWith("dom:")) {
      const target = this.resolvedTargets.get(targetId);
      if (!target) {
        return failure(tool, startedAt, "stale_target", "DOM scroll target was not found in the runtime cache.", "Call target.resolve kind=dom immediately before action.scroll.", {
          provider: "dom",
          evidence: { targetId }
        });
      }
      try {
        const action = await domScroll(this.env, target, asString(args.direction, "down"), asNumber(args.amount, 3));
        return success(tool, startedAt, {
          action,
          route: "dom",
          targetId
        }, {
          provider: "dom",
          evidence: { targetId, direction: args.direction, pointerMoved: false, foregroundChanged: false }
        });
      } catch (error) {
        return failure(tool, startedAt, "provider_unavailable", error instanceof Error ? error.message : String(error), "Check DOM provider health and re-resolve the target before retrying.", {
          provider: "dom",
          evidence: { targetId, direction: args.direction }
        });
      }
    }
    if (targetId.startsWith("uia:")) {
      const target = this.resolvedTargets.get(targetId);
      if (!target) {
        return failure(tool, startedAt, "stale_target", "UIA scroll target was not found in the runtime cache.", "Call target.resolve kind=uia immediately before action.scroll.", {
          provider: "windows-host",
          evidence: { targetId }
        });
      }
      try {
        const action = await hostUiaScroll(asObject(target.query), asString(args.direction, "down"), asNumber(args.amount, 3), asNumber(args.timeoutMs, 800), this.env);
        return success(tool, startedAt, {
          action,
          route: "uia",
          targetId
        }, {
          provider: "windows-host",
          evidence: {
            targetId,
            direction: args.direction,
            pattern: action.pattern ?? null,
            pointerMoved: false,
            foregroundChanged: false,
            ...hostStatusEvidence(action)
          }
        });
      } catch (error) {
        const code = providerErrorCode(error, "provider_unavailable");
        return failure(tool, startedAt, code, error instanceof Error ? error.message : String(error), "Re-resolve a UIA ScrollPattern target, or explicitly enable an intrusive wheel fallback in a trusted profile.", {
          provider: "windows-host",
          evidence: { targetId, direction: args.direction, ...hostErrorEvidence(error) }
        });
      }
    }
    if (targetId.startsWith("maa:")) {
      const target = this.resolvedTargets.get(targetId);
      if (!target) {
        return failure(tool, startedAt, "stale_target", "Maa scroll target was not found in the runtime cache.", "Call target.resolve kind=text or kind=image immediately before action.scroll.", {
          provider: "maa",
          evidence: { targetId }
        });
      }
      if (!isMaaLowImpactActionEnabled(this.env)) {
        return failure(tool, startedAt, "capability_disabled", "Maa low-impact action route is disabled.", "Set WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION=1 only for a trusted profile, then retry.", {
          provider: "maa",
          evidence: { targetId, enableEnv: "WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION", automationProfile: resolveAutomationProfile(this.env) }
        });
      }
      try {
        const action = await maaScroll(target, asString(args.direction, "down"), asNumber(args.amount, 3), this.env);
        return success(tool, startedAt, {
          action,
          route: "maa",
          targetId
        }, {
          provider: "maa",
          evidence: {
            targetId,
            direction: args.direction,
            pointerMoved: false,
            foregroundChanged: false,
            mode: action.mode ?? "unknown"
          }
        });
      } catch (error) {
        const code = providerErrorCode(error, "provider_unavailable");
        return failure(tool, startedAt, code, error instanceof Error ? error.message : String(error), "Check Maa provider health and re-resolve the target before retrying.", {
          provider: "maa",
          evidence: { targetId, direction: args.direction, ...providerErrorEvidence(error) }
        });
      }
    }
    return failure(tool, startedAt, "intrusive_fallback_required", "No low-impact scroll provider is available for this target in the lightweight runtime.", "Use UIA ScrollPattern, DOM scroll, or explicitly enable intrusive wheel fallback in a trusted profile.", {
      evidence: { targetId, direction: args.direction, pointerMoved: false }
    });
  }

  private async actionSetValue(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const targetId = asString(args.targetId);
    const value = asString(args.value);
    if (typeof args.value !== "string") {
      return failure(tool, startedAt, "validation_failed", "action.setValue requires value.", "Provide value as a string.", {
        evidence: { targetId }
      });
    }
    if (targetId.startsWith("dom:")) {
      const target = this.resolvedTargets.get(targetId);
      if (!target) {
        return failure(tool, startedAt, "stale_target", "DOM setValue target was not found in the runtime cache.", "Call target.resolve kind=dom immediately before action.setValue.", {
          provider: "dom",
          evidence: { targetId }
        });
      }
      try {
        const action = await domSetValue(this.env, target, value);
        return success(tool, startedAt, {
          action,
          route: "dom",
          targetId,
          valueLength: value.length
        }, {
          provider: "dom",
          evidence: { targetId, valueLength: value.length, pointerMoved: false, foregroundChanged: false }
        });
      } catch (error) {
        const code = providerErrorCode(error, "provider_unavailable");
        return failure(tool, startedAt, code, error instanceof Error ? error.message : String(error), "Check DOM provider health, re-resolve the target, or use a target with value/contenteditable support.", {
          provider: "dom",
          evidence: { targetId, valueLength: value.length, ...providerErrorEvidence(error) }
        });
      }
    }
    if (targetId.startsWith("uia:")) {
      const target = this.resolvedTargets.get(targetId);
      if (!target) {
        return failure(tool, startedAt, "stale_target", "UIA setValue target was not found in the runtime cache.", "Call target.resolve kind=uia immediately before action.setValue.", {
          provider: "windows-host",
          evidence: { targetId }
        });
      }
      try {
        const action = await hostUiaSetValue(asObject(target.query), value, asNumber(args.timeoutMs, 800), this.env);
        return success(tool, startedAt, {
          action,
          route: "uia",
          targetId,
          valueLength: value.length
        }, {
          provider: "windows-host",
          evidence: {
            targetId,
            valueLength: value.length,
            pattern: action.pattern ?? null,
            pointerMoved: false,
            foregroundChanged: false,
            ...hostStatusEvidence(action)
          }
        });
      } catch (error) {
        const code = providerErrorCode(error, "provider_unavailable");
        return failure(tool, startedAt, code, error instanceof Error ? error.message : String(error), "Re-resolve a UIA ValuePattern target, or explicitly enable keyboard fallback in a trusted profile.", {
          provider: "windows-host",
          evidence: { targetId, valueLength: value.length, ...hostErrorEvidence(error) }
        });
      }
    }
    return failure(tool, startedAt, "intrusive_fallback_required", "No low-impact setValue provider is available for this target.", "Resolve a UIA ValuePattern or DOM value target, or explicitly enable keyboard fallback in a trusted profile.", {
      evidence: { targetId, valueLength: value.length, pointerMoved: false }
    });
  }

  private async actionSelect(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const targetId = asString(args.targetId);
    const value = asString(args.value);
    if (typeof args.value !== "string") {
      return failure(tool, startedAt, "validation_failed", "action.select requires value.", "Provide value as a string.", {
        evidence: { targetId }
      });
    }
    if (targetId.startsWith("dom:")) {
      const target = this.resolvedTargets.get(targetId);
      if (!target) {
        return failure(tool, startedAt, "stale_target", "DOM select target was not found in the runtime cache.", "Call target.resolve kind=dom immediately before action.select.", {
          provider: "dom",
          evidence: { targetId }
        });
      }
      try {
        const action = await domSelect(this.env, target, value);
        return success(tool, startedAt, {
          action,
          route: "dom",
          targetId,
          valueLength: value.length
        }, {
          provider: "dom",
          evidence: { targetId, valueLength: value.length, pointerMoved: false, foregroundChanged: false }
        });
      } catch (error) {
        const code = providerErrorCode(error, "provider_unavailable");
        return failure(tool, startedAt, code, error instanceof Error ? error.message : String(error), "Check DOM provider health, re-resolve the target, or use a select element with a matching option.", {
          provider: "dom",
          evidence: { targetId, valueLength: value.length, ...providerErrorEvidence(error) }
        });
      }
    }
    if (targetId.startsWith("uia:")) {
      const target = this.resolvedTargets.get(targetId);
      if (!target) {
        return failure(tool, startedAt, "stale_target", "UIA select target was not found in the runtime cache.", "Call target.resolve kind=uia immediately before action.select.", {
          provider: "windows-host",
          evidence: { targetId }
        });
      }
      try {
        const action = await hostUiaSelect(asObject(target.query), value, asNumber(args.timeoutMs, 800), this.env);
        return success(tool, startedAt, {
          action,
          route: "uia",
          targetId,
          valueLength: value.length
        }, {
          provider: "windows-host",
          evidence: {
            targetId,
            valueLength: value.length,
            pattern: action.pattern ?? null,
            pointerMoved: false,
            foregroundChanged: false,
            ...hostStatusEvidence(action)
          }
        });
      } catch (error) {
        const code = providerErrorCode(error, "provider_unavailable");
        return failure(tool, startedAt, code, error instanceof Error ? error.message : String(error), "Re-resolve a UIA SelectionItem target or selectable container, or explicitly enable pointer fallback in a trusted profile.", {
          provider: "windows-host",
          evidence: { targetId, valueLength: value.length, ...hostErrorEvidence(error) }
        });
      }
    }
    return failure(tool, startedAt, "intrusive_fallback_required", "No low-impact select provider is available for this target.", "Resolve a UIA SelectionItem target or DOM select target, or explicitly enable pointer fallback in a trusted profile.", {
      evidence: { targetId, valueLength: value.length, pointerMoved: false }
    });
  }

  private async screenshotCapture(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const now = nowMs();
    const targetId = asString(args.targetId);
    const rememberedTarget = targetId ? this.resolvedTargets.get(targetId) : undefined;
    const windowHandleHash = asString(args.windowHandleHash) || asString(rememberedTarget?.windowHandleHash);

    if (!targetId && !windowHandleHash) {
      return failure(tool, startedAt, "validation_failed", "screenshot.capture requires targetId or windowHandleHash.", "Resolve a target or pass a current windowHandleHash before requesting capture.", {
        provider: "capture-router",
        evidence: {
          captureReliable: false,
          fallbackRequired: true,
          captureMethod: "none",
          targetRequired: true
        }
      });
    }

    const elapsed = now - this.lastScreenshotAt;
    if (elapsed < SCREENSHOT_MIN_INTERVAL_MS) {
      return failure(tool, startedAt, "budget_exceeded", "Screenshot capture is throttled to at least 1000 ms between captures.", "Wait before retrying, or reuse the previous artifact.", {
        evidence: { minIntervalMs: SCREENSHOT_MIN_INTERVAL_MS, elapsedMs: elapsed }
      });
    }

    if (!isWindows() && !targetId.startsWith("dom:")) {
      return failure(tool, startedAt, "provider_unavailable", "Non-DOM screenshot capture requires Windows in the lightweight runtime.", "Use a DOM/CDP target or run this tool on Windows.", {
        provider: "capture-router",
        evidence: {
          targetId: targetId || null,
          windowHandleHash: windowHandleHash || null,
          windowState: "unknown",
          captureMethod: "none",
          captureReliable: false,
          artifactRef: null,
          providerEvidence: { platform: process.platform },
          fallbackRequired: true
        }
      });
    }

    this.lastScreenshotAt = now;

    const artifactId = `screenshot_${randomUUID()}`;
    const artifactDir = join(runtimeDir(this.env), "artifacts");
    await mkdir(artifactDir, { recursive: true });
    const artifactPath = join(artifactDir, `${artifactId}.png`);

    try {
      const capture = await this.captureWithBestProvider(artifactPath, windowHandleHash, targetId);
      const file = await stat(artifactPath);
      const provider = String(capture.provider ?? "windows-host");
      const captureMethod = String(capture.captureMethod ?? "desktop-copy-from-screen");
      const captureReliable = capture.captureReliable === true;
      const fallbackRequired = capture.fallbackRequired === true || !captureReliable;
      return success(tool, startedAt, {
        artifactRef: `wcm-artifact://${artifactId}`,
        artifactPath,
        bytes: file.size,
        windowState: capture.windowState ?? "visible",
        captureMethod,
        captureReliable,
        stalenessMs: 0,
        fallbackRequired,
        providerEvidence: {
          provider,
          mode: capture.mode ?? "exec-probe",
          bounds: {
            left: capture.left,
            top: capture.top,
            width: capture.width,
            height: capture.height
          },
          windowHandleHash: asString(capture.windowHandleHash) || windowHandleHash || null,
          targetId: targetId || null,
          fallbackRequired
        }
      }, {
        provider,
        evidence: {
          artifactRef: `wcm-artifact://${artifactId}`,
          artifactPath,
          captureReliable,
          captureMethod,
          windowState: capture.windowState ?? "visible",
          fallbackRequired,
          ...hostStatusEvidence(capture)
        }
      });
    } catch (error) {
      const code = providerErrorCode(error, "provider_unavailable");
      return failure(tool, startedAt, code, error instanceof Error ? error.message : String(error), "Start the native host, DOM, or Maa provider for an alternate screenshot path.", {
        provider: captureFailureProvider(error, targetId),
        evidence: {
          artifactPath,
          targetId: targetId || null,
          windowHandleHash: windowHandleHash || null,
          windowState: "unknown",
          captureMethod: "none",
          captureReliable: false,
          fallbackRequired: true,
          ...providerErrorEvidence(error, hostErrorEvidence(error))
        }
      });
    }
  }

  private async windowList(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const limit = asNumber(args.limit, 50);
    const includeUntitled = args.includeUntitled === true;
    try {
      const host = await hostWindowList(limit, includeUntitled, this.env);
      return success(tool, startedAt, {
        windows: Array.isArray(host.windows) ? host.windows : [],
        count: host.count ?? 0,
        limitedTo: Math.max(1, Math.min(limit, 200))
      }, {
        provider: "windows-host",
        evidence: { rawHandlesRedacted: true, boundsProvider: "windows-host", mode: host.mode ?? "exec-probe", ...hostStatusEvidence(host) }
      });
    } catch {
      // Keep default tools useful before the .NET host is built.
    }
    const windows = await listWindows(limit, includeUntitled);
    return success(tool, startedAt, {
      windows,
      count: windows.length,
      limitedTo: Math.max(1, Math.min(limit, 200))
    }, {
      provider: "powershell-probe",
      evidence: { rawHandlesRedacted: true, boundsProvider: "not-yet-started", windowsStatus: "host_unreachable" }
    });
  }

  private async windowActive(tool: ToolDefinition, startedAt: number): Promise<ToolResult> {
    try {
      const host = await hostWindowActive(this.env);
      return success(tool, startedAt, {
        active: host.active ?? null,
        lastInputAgeMs: host.lastInputAgeMs ?? null,
        permissionBoundary: host.permissionBoundary ?? "unknown"
      }, {
        provider: "windows-host",
        evidence: { rawHandleRedacted: true, mode: host.mode ?? "exec-probe", ...hostStatusEvidence(host) }
      });
    } catch {
      // Fall back to PowerShell if the host is absent or blocked.
    }
    const active = await activeWindow();
    return success(tool, startedAt, {
      active,
      lastInputAgeMs: null,
      permissionBoundary: "unknown"
    }, {
      provider: "powershell-probe",
      evidence: { rawHandleRedacted: true, windowsStatus: "host_unreachable" }
    });
  }

  private async windowFocus(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const windowHandleHash = asString(args.windowHandleHash);
    if (!windowHandleHash) {
      return failure(tool, startedAt, "validation_failed", "window.focus requires windowHandleHash.", "Pass a handle hash from window.list or window.active.", {
        provider: "windows-host",
        evidence: { rawHandleRedacted: true }
      });
    }

    try {
      const action = await hostWindowFocus(windowHandleHash, this.env);
      return success(tool, startedAt, {
        action,
        windowHandleHash,
        window: action.window ?? null
      }, {
        provider: "windows-host",
        evidence: windowsHostActionSuccessEvidence(action, this.env, {
          rawHandleRedacted: true,
          windowHandleHash,
          foregroundChanged: action.foregroundChanged === true,
          pointerMoved: false,
          keyboardInput: false,
          alreadyForeground: action.alreadyForeground === true
        })
      });
    } catch (error) {
      return windowsHostActionFailure(tool, startedAt, error, "Use window.list to refresh the handle hash, or retry after user interaction if Windows denied foreground activation.", {
        rawHandleRedacted: true,
        windowHandleHash,
        foregroundChanged: false,
        pointerMoved: false,
        keyboardInput: false
      });
    }
  }

  private async windowRestore(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const windowHandleHash = asString(args.windowHandleHash);
    if (!windowHandleHash) {
      return failure(tool, startedAt, "validation_failed", "window.restore requires windowHandleHash.", "Pass a handle hash from window.list or window.active.", {
        provider: "windows-host",
        evidence: { rawHandleRedacted: true }
      });
    }

    try {
      const action = await hostWindowRestore(windowHandleHash, this.env);
      return success(tool, startedAt, {
        action,
        windowHandleHash,
        window: action.after ?? null
      }, {
        provider: "windows-host",
        evidence: windowsHostActionSuccessEvidence(action, this.env, {
          rawHandleRedacted: true,
          windowHandleHash,
          restoreRecommended: action.restoreRecommended === true,
          restoreApplied: action.restoreApplied === true,
          foregroundChanged: action.foregroundChanged === true,
          boundsChanged: action.boundsChanged === true,
          pointerMoved: false,
          keyboardInput: false
        })
      });
    } catch (error) {
      return windowsHostActionFailure(tool, startedAt, error, "Use window.list to refresh the handle hash, or retry after the target window becomes available.", {
        rawHandleRedacted: true,
        windowHandleHash,
        restoreRecommended: false,
        restoreApplied: false,
        foregroundChanged: false,
        boundsChanged: false,
        pointerMoved: false,
        keyboardInput: false
      });
    }
  }

  private async pointerMove(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const x = asNumber(args.x, Number.NaN);
    const y = asNumber(args.y, Number.NaN);
    if (!Number.isFinite(x) || !Number.isFinite(y)) {
      return failure(tool, startedAt, "validation_failed", "pointer.move requires numeric x and y.", "Pass screen coordinates from target.preview, screenshot evidence, or a guarded point target.", {
        provider: "windows-host",
        evidence: { pointerMoved: false }
      });
    }

    try {
      const action = await hostPointerMove(x, y, this.env);
      return success(tool, startedAt, {
        action,
        x: Math.trunc(x),
        y: Math.trunc(y)
      }, {
        provider: "windows-host",
        evidence: windowsHostActionSuccessEvidence(action, this.env, {
          x: Math.trunc(x),
          y: Math.trunc(y),
          pointerMoved: action.pointerMoved === true,
          foregroundChanged: false,
          keyboardInput: false
        })
      });
    } catch (error) {
      return windowsHostActionFailure(tool, startedAt, error, "Check provider.health for Windows Host status, then retry with visible screen coordinates.", {
        x: Math.trunc(x),
        y: Math.trunc(y),
        pointerMoved: false,
        foregroundChanged: false,
        keyboardInput: false
      });
    }
  }

  private async pointerClick(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const x = asNumber(args.x, Number.NaN);
    const y = asNumber(args.y, Number.NaN);
    if (!Number.isFinite(x) || !Number.isFinite(y)) {
      return failure(tool, startedAt, "validation_failed", "pointer.click requires numeric x and y.", "Pass screen coordinates from target.preview, screenshot evidence, or a guarded point target.", {
        provider: "windows-host",
        evidence: { pointerMoved: false }
      });
    }

    try {
      const action = await hostPointerClick(x, y, this.env);
      return success(tool, startedAt, {
        action,
        x: Math.trunc(x),
        y: Math.trunc(y)
      }, {
        provider: "windows-host",
        evidence: windowsHostActionSuccessEvidence(action, this.env, {
          x: Math.trunc(x),
          y: Math.trunc(y),
          pointerMoved: action.pointerMoved === true,
          pointerClicked: action.pointerClicked === true,
          foregroundChanged: action.foregroundChanged === true,
          keyboardInput: false
        })
      });
    } catch (error) {
      return windowsHostActionFailure(tool, startedAt, error, "Check provider.health for Windows Host status, then retry with visible screen coordinates.", {
        x: Math.trunc(x),
        y: Math.trunc(y),
        pointerMoved: false,
        pointerClicked: false,
        foregroundChanged: false,
        keyboardInput: false
      });
    }
  }

  private async inputType(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const text = asString(args.text);
    if (typeof args.text !== "string" || text.length === 0) {
      return failure(tool, startedAt, "validation_failed", "input.type requires non-empty text.", "Pass text to type into the active focused control.", {
        provider: "windows-host",
        evidence: { keyboardInput: false }
      });
    }

    try {
      const action = await hostInputType(text, this.env);
      return success(tool, startedAt, {
        action,
        textLength: text.length
      }, {
        provider: "windows-host",
        evidence: windowsHostActionSuccessEvidence(action, this.env, {
          textLength: text.length,
          keyboardInput: action.keyboardInput === true,
          pointerMoved: false,
          foregroundChanged: false
        })
      });
    } catch (error) {
      return windowsHostActionFailure(tool, startedAt, error, "Focus the target control through a trusted profile, then retry keyboard fallback.", {
        textLength: text.length,
        keyboardInput: false,
        pointerMoved: false,
        foregroundChanged: false
      });
    }
  }

  private async inputKey(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const key = asString(args.key);
    if (typeof args.key !== "string" || key.trim().length === 0) {
      return failure(tool, startedAt, "validation_failed", "input.key requires key.", "Pass a supported key name such as Enter, Escape, Tab, Backspace, Delete, or ArrowDown.", {
        provider: "windows-host",
        evidence: { keyboardInput: false }
      });
    }

    try {
      const action = await hostInputKey(key, this.env);
      return success(tool, startedAt, {
        action,
        key
      }, {
        provider: "windows-host",
        evidence: windowsHostActionSuccessEvidence(action, this.env, {
          key,
          keyboardInput: action.keyboardInput === true,
          pointerMoved: false,
          foregroundChanged: false
        })
      });
    } catch (error) {
      return windowsHostActionFailure(tool, startedAt, error, "Focus the target control through a trusted profile, then retry keyboard fallback.", {
        key,
        keyboardInput: false,
        pointerMoved: false,
        foregroundChanged: false
      });
    }
  }

  private async clipboardGet(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const maxChars = asNumber(args.maxChars, 200000);
    const includeText = args.includeText === true;
    try {
      const host = await hostClipboardGet(maxChars, includeText, this.env);
      return success(tool, startedAt, {
        clipboard: asObject(host.clipboard)
      }, {
        provider: "windows-host",
        evidence: { textLogged: false, includeText, mode: host.mode ?? "exec-probe", ...hostStatusEvidence(host) }
      });
    } catch {
      // Fall back to PowerShell because clipboard read is a default low-impact tool.
    }
    const clipboard = await readClipboard(maxChars, includeText);
    return success(tool, startedAt, {
      clipboard
    }, {
      provider: "powershell-probe",
      evidence: { textLogged: false, includeText, windowsStatus: "host_unreachable" }
    });
  }

  private async clipboardSet(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const text = asString(args.text);
    const result = await writeClipboard(text);
    return success(tool, startedAt, {
      clipboard: result
    }, {
      provider: "powershell-probe",
      evidence: { textLogged: false, wroteText: true }
    });
  }

  private async domFindTool(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    try {
      const target = await domFind(this.env, args);
      this.rememberTarget(target);
      return success(tool, startedAt, {
        target
      }, {
        provider: "dom",
        evidence: {
          selector: args.selector ?? null,
          text: args.text ?? null,
          role: args.role ?? null
        }
      });
    } catch (error) {
      const code = providerErrorCode(error, "provider_unavailable");
      return failure(tool, startedAt, code, error instanceof Error ? error.message : String(error), "Set WINDOWS_CONTROL_MCP_CDP_ENDPOINT to a live CDP endpoint and refine selector/text/role/page constraints.", {
        provider: "dom",
        evidence: {
          endpointConfigured: Boolean(this.env.WINDOWS_CONTROL_MCP_CDP_ENDPOINT),
          automationProfile: resolveAutomationProfile(this.env),
          ...providerErrorEvidence(error)
        }
      });
    }
  }

  private async execRun(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const reason = asString(args.reason, isTrustedFullAuto(this.env) ? fullAutoReason(tool, this.env) : "");
    const result = await runArgvOnly({
      argv: args.argv,
      cwd: args.cwd,
      timeoutMs: args.timeoutMs
    });
    const exitCode = result.exitCode;
    const audit = await writeAuditRecord(this.env, {
      action: tool.name,
      capability: tool.capability,
      profile: resolveAutomationProfile(this.env),
      reason,
      summary: {
        argv: Array.isArray(args.argv) ? args.argv : [],
        cwd: typeof args.cwd === "string" ? args.cwd : null,
        exitCode,
        timedOut: result.timedOut === true,
        stdoutBytes: result.stdoutBytes ?? 0,
        stderrBytes: result.stderrBytes ?? 0,
        shell: false
      }
    });
    return success(tool, startedAt, {
      auditId: audit.auditId,
      execution: result
    }, {
      warnings: exitCode === 0 ? [] : ["Process exited with a non-zero status."],
      evidence: {
        argvOnly: true,
        shell: false,
        auditPath: audit.auditPath,
        reason,
        automationProfile: resolveAutomationProfile(this.env),
        trustedFullAuto: isTrustedFullAuto(this.env),
        expectedImpact: asStringArray(args.expectedImpact)
      }
    });
  }

  private async adminRequest(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const reason = asString(args.reason, isTrustedFullAuto(this.env) ? fullAutoReason(tool, this.env) : "");
    const request = await createAdminRequest(this.env, {
      action: args.action,
      reason,
      expectedImpact: args.expectedImpact
    });
    const audit = await writeAuditRecord(this.env, {
      action: tool.name,
      capability: tool.capability,
      profile: resolveAutomationProfile(this.env),
      reason,
      summary: {
        requestedAction: typeof args.action === "string" ? args.action : null,
        pendingRequestPath: request.path ?? null,
        noElevationPerformed: true
      }
    });
    return success(tool, startedAt, request, {
      evidence: {
        auditId: audit.auditId,
        auditPath: audit.auditPath,
        noElevationPerformed: true,
        brokerRequired: true,
        automationProfile: resolveAutomationProfile(this.env),
        trustedFullAuto: isTrustedFullAuto(this.env)
      }
    });
  }

  private async workflowRun(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const originalSteps = Array.isArray(args.steps) ? args.steps.map((step) => stripWorkflowStepResponseControlArgs(step)) : [];
    if (originalSteps.length === 0 || originalSteps.length > WORKFLOW_MAX_STEPS) {
      return failure(tool, startedAt, "validation_failed", `workflow.run requires 1-${WORKFLOW_MAX_STEPS} steps.`, "Provide a non-empty serial workflow with at most 20 steps.");
    }

    const parsedRecoveryPatches = parseWorkflowRecoveryPatches(args.recoveryPatches, originalSteps.length);
    const steps = applyWorkflowRecoveryPatches(originalSteps, parsedRecoveryPatches.patches);
    const recoveryPatchSummary = workflowRecoveryPatchSummary(parsedRecoveryPatches.patches, parsedRecoveryPatches.requestedCount, parsedRecoveryPatches.error);
    const recoveryPatchProvenance = workflowRecoveryPatchProvenance(args, parsedRecoveryPatches.requestedCount > 0);
    const dryRun = args.dryRun === true;
    const expectedPlanId = asString(args.expectedPlanId);
    const idempotencyKey = asString(args.idempotencyKey);
    const workflowReplayKey = idempotencyKey.length > 0 ? `${WORKFLOW_RUN_REPLAY_PREFIX}${idempotencyKey}` : "";
    const reason = asString(args.reason, isTrustedFullAuto(this.env) ? fullAutoReason(tool, this.env) : "");
    const workflowPlan = buildWorkflowPlan({
      steps,
      maxSteps: WORKFLOW_MAX_STEPS,
      recoveryPatchSummary,
      recoveryPatchProvenance
    });
    const plannedTools = workflowPlan.plannedTools;
    const workflowPlanInput = workflowPlan.planInput;
    const currentPlanId = workflowPlan.currentPlanId;
    const workflowPlanSummary = workflowPlan.planSummary;

    if (parsedRecoveryPatches.error) {
      const planSummary = {
        ...workflowPlanSummary("plan-blocked", {
          readyToRun: false,
          willExecute: false,
          blockedReason: "recoveryPatches",
          recommendedAction: "refine-target"
        }),
        ...recoveryPatchSummary,
        ...recoveryPatchProvenance
      };
      const auditSummary = workflowAuditSummary("skipped-plan-blocked", {
        reason: "recoveryPatches",
        willWrite: false,
        written: false
      });
      const recoverySummary = workflowRecoverySummary("refine-target", {
        reason: asString(parsedRecoveryPatches.error.reason, "recoveryPatches"),
        failedStep: "recoveryPatches",
        retryable: true,
        nextPlanRequired: true,
        nextInputPath: "recoveryPatches",
        nextInputValue: null,
        nextInputFeasible: false,
        nextRetryClass: "input-refinement"
      });
      const executionSummary = workflowExecutionSummary("blocked", steps.length, {
        failedStep: "recoveryPatches",
        errorCode: "validation_failed"
      });
      return failure(tool, startedAt, "validation_failed", "workflow.run recoveryPatches contains an unsupported patch.", "Use patches returned by innerRecoveryWorkflowInputPatches.", {
        evidence: {
          automationProfile: resolveAutomationProfile(this.env),
          planAccepted: false,
          serial: true,
          maxSteps: WORKFLOW_MAX_STEPS,
          plannedSteps: steps.length,
          ...recoveryPatchSummary,
          ...recoveryPatchProvenance,
          planSummary,
          auditSummary,
          recoverySummary,
          executionSummary
        }
      });
    }

    const workflowPlanDiff = (
      status: "baseline" | "matched" | "changed",
      reason: "dryRun" | "expectedPlanId" | "idempotencyKey",
      options: {
        previousPlanId?: string | null;
        sourceAuditId?: string | null;
        nextInputPath?: "expectedPlanId" | "idempotencyKey";
        nextInputValue?: string | null;
        nextInputFeasible?: boolean;
        expectedPlanRefreshRequired?: boolean;
        idempotencyBindingAffected?: boolean;
      } = {}
    ): JsonObject => planDiffEvidence({
      status,
      toolName: tool.name,
      currentPlanId,
      expectedPlanId: expectedPlanId || null,
      idempotencyKey,
      plannedTools,
      planInputFields: workflowPlan.planInputFields,
      reason,
      ...options
    });
    const planAccepted = expectedPlanId.length === 0 || expectedPlanId === currentPlanId;
    const readyPlanSummary = workflowPlanSummary("ready", {
      readyToRun: true,
      willExecute: !dryRun,
      recommendedAction: dryRun ? "submit-plan" : "execute"
    });
    const readyRecoverySummary = workflowRecoverySummary(dryRun ? "submit-plan" : "none", {
      reason: dryRun ? "dryRun" : null,
      retryable: dryRun,
      nextPlanRequired: false,
      nextInputPath: dryRun ? "expectedPlanId" : null,
      nextInputValue: dryRun ? currentPlanId : null,
      nextInputFeasible: dryRun
    });

    for (let index = 0; index < steps.length; index += 1) {
      const step = asObject(steps[index]);
      const stepTool = asString(step.tool);
      if (!WORKFLOW_ALLOWLIST.has(stepTool) || stepTool === "workflow.run") {
        const planSummary = workflowPlanSummary("plan-blocked", {
          readyToRun: false,
          willExecute: false,
          blockedReason: "workflowAllowlist",
          recommendedAction: "refresh-plan"
        });
        const auditSummary = workflowAuditSummary("skipped-plan-blocked", {
          reason: "workflowAllowlist",
          willWrite: false,
          written: false
        });
        const recoverySummary = workflowRecoverySummary("refine-target", {
          reason: "workflowAllowlist",
          failedStep: `steps.${index}.tool`,
          retryable: true,
          nextPlanRequired: true,
          nextInputPath: `steps.${index}.tool`,
          nextInputValue: null,
          nextInputFeasible: false,
          nextRetryClass: "input-refinement"
        });
        const executionSummary = workflowExecutionSummary("blocked", steps.length, {
          failedStep: `steps.${index}.tool`,
          errorCode: "validation_failed"
        });
        return failure(tool, startedAt, "validation_failed", `Workflow step ${index} uses a disallowed tool: ${stepTool}`, "Use only the internal Windows Control MCP workflow allowlist.", {
          evidence: {
            automationProfile: resolveAutomationProfile(this.env),
            planId: currentPlanId,
            expectedPlanId: expectedPlanId || null,
            planAccepted,
            serial: true,
            maxSteps: WORKFLOW_MAX_STEPS,
            plannedSteps: steps.length,
            ...recoveryPatchSummary,
            ...recoveryPatchProvenance,
            failedStepIndex: index,
            stepTool,
            planSummary,
            auditSummary,
            recoverySummary,
            executionSummary
          }
        });
      }
      if (this.isWorkflowSystemTool(stepTool) && !["system-auto", "dev-auto"].includes(resolveAutomationProfile(this.env))) {
        const planSummary = workflowPlanSummary("plan-blocked", {
          readyToRun: false,
          willExecute: false,
          blockedReason: "automationProfile",
          recommendedAction: "refresh-plan"
        });
        const auditSummary = workflowAuditSummary("skipped-plan-blocked", {
          reason: "automationProfile",
          willWrite: false,
          written: false
        });
        const recoverySummary = workflowRecoverySummary("refresh-plan", {
          reason: "automationProfile",
          failedStep: `steps.${index}.tool`,
          retryable: true,
          nextPlanRequired: true,
          nextInputPath: "automationProfile",
          nextInputValue: "system-auto",
          nextInputFeasible: false,
          nextRetryClass: "plan-refresh"
        });
        const executionSummary = workflowExecutionSummary("blocked", steps.length, {
          failedStep: `steps.${index}.tool`,
          errorCode: "capability_disabled"
        });
        return failure(tool, startedAt, "capability_disabled", `Workflow step ${index} requires system-auto or dev-auto: ${stepTool}`, "Use desktop workflow steps only, or enable a system automation profile for exec/admin/Maa pipeline steps.", {
          evidence: {
            stepTool,
            failedStepIndex: index,
            planId: currentPlanId,
            expectedPlanId: expectedPlanId || null,
            planAccepted,
            serial: true,
            maxSteps: WORKFLOW_MAX_STEPS,
            plannedSteps: steps.length,
            ...recoveryPatchSummary,
            ...recoveryPatchProvenance,
            automationProfile: resolveAutomationProfile(this.env),
            requiredProfiles: ["system-auto", "dev-auto"],
            planSummary,
            auditSummary,
            recoverySummary,
            executionSummary
          }
        });
      }
      if (this.isWorkflowPhysicalInputTool(stepTool) && !["input-auto", "dev-auto"].includes(resolveAutomationProfile(this.env))) {
        const planSummary = workflowPlanSummary("plan-blocked", {
          readyToRun: false,
          willExecute: false,
          blockedReason: "automationProfile",
          recommendedAction: "refresh-plan"
        });
        const auditSummary = workflowAuditSummary("skipped-plan-blocked", {
          reason: "automationProfile",
          willWrite: false,
          written: false
        });
        const recoverySummary = workflowRecoverySummary("refresh-plan", {
          reason: "automationProfile",
          failedStep: `steps.${index}.tool`,
          retryable: true,
          nextPlanRequired: true,
          nextInputPath: "automationProfile",
          nextInputValue: "dev-auto",
          nextInputFeasible: false,
          nextRetryClass: "plan-refresh"
        });
        const executionSummary = workflowExecutionSummary("blocked", steps.length, {
          failedStep: `steps.${index}.tool`,
          errorCode: "capability_disabled"
        });
        return failure(tool, startedAt, "capability_disabled", `Workflow step ${index} requires input-auto or dev-auto: ${stepTool}`, "Use non-physical workflow steps, or enable dev-auto for workflows that require pointer or keyboard fallback.", {
          evidence: {
            stepTool,
            failedStepIndex: index,
            planId: currentPlanId,
            expectedPlanId: expectedPlanId || null,
            planAccepted,
            serial: true,
            maxSteps: WORKFLOW_MAX_STEPS,
            plannedSteps: steps.length,
            ...recoveryPatchSummary,
            ...recoveryPatchProvenance,
            automationProfile: resolveAutomationProfile(this.env),
            requiredProfiles: ["input-auto", "dev-auto"],
            planSummary,
            auditSummary,
            recoverySummary,
            executionSummary
          }
        });
      }
    }

    if (!planAccepted) {
      const planDiff = workflowPlanDiff("changed", "expectedPlanId");
      const blockedPlanSummary = workflowPlanSummary("plan-blocked", {
        readyToRun: false,
        willExecute: false,
        blockedReason: "expectedPlanId",
        recommendedAction: "refresh-plan"
      });
      const auditSummary = workflowAuditSummary("skipped-plan-blocked", {
        reason: "expectedPlanId",
        willWrite: false,
        written: false
      });
      const recoverySummary = workflowRecoverySummary("refresh-plan", {
        reason: "expectedPlanId",
        failedStep: "plan",
        retryable: true,
        nextPlanRequired: true,
        nextInputPath: "expectedPlanId",
        nextInputValue: currentPlanId,
        nextInputFeasible: true
      });
      const executionSummary = workflowExecutionSummary("blocked", steps.length, {
        failedStep: "plan",
        errorCode: "validation_failed"
      });
      return failure(tool, startedAt, "validation_failed", "workflow.run expectedPlanId does not match the current plan.", "Run dryRun again or pass the matching planId for the current workflow steps.", {
        evidence: {
          automationProfile: resolveAutomationProfile(this.env),
          dryRun: false,
          replay: false,
          planId: currentPlanId,
          expectedPlanId,
          idempotencyKey: idempotencyKey || null,
          planAccepted: false,
          serial: true,
          maxSteps: WORKFLOW_MAX_STEPS,
          plannedSteps: steps.length,
          ...recoveryPatchSummary,
          ...recoveryPatchProvenance,
          planDiff,
          planSummary: blockedPlanSummary,
          auditSummary,
          recoverySummary,
          executionSummary
        }
      });
    }

    if (!dryRun && workflowReplayKey.length > 0) {
      const replay = this.completedIdempotencyKeys.get(workflowReplayKey);
      if (replay) {
        const storedPatchEvidence = storedWorkflowRecoveryPatchEvidence(replay.data);
        const currentPatchEvidence = currentWorkflowRecoveryPatchEvidence(recoveryPatchSummary);
        if (replay.planId !== currentPlanId) {
          const planDiff = workflowPlanDiff("changed", "idempotencyKey", {
            previousPlanId: replay.planId,
            sourceAuditId: replay.sourceAuditId ?? null,
            nextInputPath: "idempotencyKey",
            nextInputValue: null,
            nextInputFeasible: false,
            expectedPlanRefreshRequired: false,
            idempotencyBindingAffected: true
          });
          const blockedPlanSummary = workflowPlanSummary("plan-blocked", {
            readyToRun: false,
            willExecute: false,
            blockedReason: "idempotencyKey",
            recommendedAction: "change-idempotency-key"
          });
          const auditSummary = workflowAuditSummary("skipped-plan-blocked", {
            reason: "idempotencyKey",
            willWrite: false,
            written: false
          });
          const recoverySummary = workflowRecoverySummary("change-idempotency-key", {
            reason: "idempotencyKey",
            failedStep: "plan",
            retryable: true,
            nextPlanRequired: true,
            nextInputPath: "idempotencyKey",
            nextInputValue: null,
            nextInputFeasible: false
          });
          const executionSummary = workflowExecutionSummary("blocked", steps.length, {
            failedStep: "plan",
            errorCode: "validation_failed"
          });
          return failure(tool, startedAt, "validation_failed", "workflow.run idempotencyKey is already bound to a different plan.", "Reuse the key only with the same planId, or provide a new idempotencyKey for the changed workflow steps.", {
            evidence: {
              automationProfile: resolveAutomationProfile(this.env),
              dryRun: false,
              replay: false,
              idempotencyKey,
              planId: currentPlanId,
              previousPlanId: replay.planId,
              ...(replay.sourceAuditId ? { sourceAuditId: replay.sourceAuditId } : {}),
              expectedPlanId: expectedPlanId || null,
              planAccepted,
              serial: true,
              maxSteps: WORKFLOW_MAX_STEPS,
              plannedSteps: steps.length,
              ...storedPatchEvidence,
              ...currentPatchEvidence,
              planDiff,
              planSummary: blockedPlanSummary,
              auditSummary,
              recoverySummary,
              executionSummary
            }
          });
        }
        const replayPlanSummary = workflowPlanSummary("replay", {
          readyToRun: true,
          willExecute: false,
          recommendedAction: "use-replay"
        });
        Object.assign(replayPlanSummary, storedPatchEvidence);
        const auditSummary = workflowAuditSummary("replay-not-written", {
          reason: "idempotency-replay",
          willWrite: false,
          written: false
        });
        const recoverySummary = workflowRecoverySummary("use-replay", {
          reason: "idempotency-replay",
          retryable: false,
          nextPlanRequired: false
        });
        const executionSummary = workflowExecutionSummary("replay", steps.length);
        return success(tool, startedAt, {
          ...replay.data,
          planSummary: replayPlanSummary,
          auditSummary,
          recoverySummary,
          executionSummary,
          replay: true,
          ...(replay.sourceAuditId ? { sourceAuditId: replay.sourceAuditId } : {}),
          ...storedPatchEvidence,
          idempotencyKey
        }, {
          evidence: {
            automationProfile: resolveAutomationProfile(this.env),
            trustedFullAuto: isTrustedFullAuto(this.env),
            replay: true,
            ...(replay.sourceAuditId ? { sourceAuditId: replay.sourceAuditId } : {}),
            idempotencyKey,
            planId: currentPlanId,
            expectedPlanId: expectedPlanId || null,
            planAccepted,
            serial: true,
            maxSteps: WORKFLOW_MAX_STEPS,
            plannedSteps: steps.length,
            ...storedPatchEvidence,
            planSummary: replayPlanSummary,
            auditSummary,
            recoverySummary,
            executionSummary
          }
        });
      }
    }

    if (dryRun) {
      const planDiff = workflowPlanDiff(expectedPlanId.length > 0 ? "matched" : "baseline", "dryRun");
      const auditSummary = workflowAuditSummary("skipped-dry-run", {
        reason: "dryRun",
        willWrite: false,
        written: false
      });
      const executionSummary = workflowExecutionSummary("dry-run", steps.length);
      return success(tool, startedAt, {
        dryRun: true,
        planId: currentPlanId,
        expectedPlanId: expectedPlanId || null,
        idempotencyKey: idempotencyKey || null,
        planAccepted,
        stepsRun: 0,
        stepResults: [],
        planSummary: readyPlanSummary,
        auditSummary,
        recoverySummary: readyRecoverySummary,
        executionSummary,
        planDiff,
        ...recoveryPatchSummary,
        ...recoveryPatchProvenance
      }, {
        evidence: {
          automationProfile: resolveAutomationProfile(this.env),
          trustedFullAuto: isTrustedFullAuto(this.env),
          dryRun: true,
          planId: currentPlanId,
          expectedPlanId: expectedPlanId || null,
          idempotencyKey: idempotencyKey || null,
          planAccepted,
          serial: true,
          maxSteps: WORKFLOW_MAX_STEPS,
          plannedSteps: steps.length,
          ...recoveryPatchSummary,
          ...recoveryPatchProvenance,
          planSummary: readyPlanSummary,
          auditSummary,
          recoverySummary: readyRecoverySummary,
          executionSummary,
          planDiff
        }
      });
    }

    const stepResults: JsonObject[] = [];
    for (let index = 0; index < steps.length; index += 1) {
      const step = asObject(steps[index]);
      const stepTool = asString(step.tool);
      const stepStarted = nowMs();
      const result = await this.runTool(stepTool, step.arguments ?? {});
      stepResults.push({
        index,
        tool: stepTool,
        ok: result.ok,
        durationMs: nowMs() - stepStarted,
        traceId: result.traceId,
        errorCode: result.error?.code ?? null,
        evidence: workflowStepEvidence(result)
      });

      if (!result.ok) {
        const errorCode = result.error?.code ?? "validation_failed";
        const failedStep = stepTool;
        const innerRecoveryHints = workflowInnerRecoveryHints(result, index);
        const recoverySummary = workflowRecoverySummary("inspect-step-results", {
          reason: errorCode,
          failedStep,
          nextEvidenceLevel: "standard"
        });
        Object.assign(recoverySummary, innerRecoveryHints);
        const executionSummary = workflowExecutionSummary("stopped", steps.length, {
          stepsRun: stepResults.length,
          stoppedAt: index,
          failedStep,
          failedTraceId: result.traceId,
          errorCode,
          lastStep: failedStep
        });
        const auditId = `audit_${randomUUID()}`;
        const auditSummary = workflowAuditSummary("written", {
          reason: "failure",
          outcome: "failure",
          willWrite: true,
          written: true,
          audit: { auditId }
        });
        const audit = await writeAuditRecord(this.env, {
          auditId,
          action: tool.name,
          capability: tool.capability,
          profile: resolveAutomationProfile(this.env),
          reason,
          summary: {
            outcome: "failure",
            planId: currentPlanId,
            expectedPlanId: expectedPlanId || null,
            idempotencyKey: idempotencyKey || null,
            planAccepted,
            ...recoveryPatchSummary,
            ...recoveryPatchProvenance,
            planSummary: readyPlanSummary,
            auditSummary,
            recoverySummary,
            executionSummary,
            stepsRun: stepResults.length,
            stoppedAt: index,
            failedTraceId: result.traceId,
            errorCode,
            stepResults
          }
        });
        return failure(tool, startedAt, result.error?.code ?? "validation_failed", `Workflow stopped at step ${index}: ${stepTool}`, "Inspect stepResults and fix the failing step before retrying.", {
          evidence: {
            reason,
            planId: currentPlanId,
            expectedPlanId: expectedPlanId || null,
            idempotencyKey: idempotencyKey || null,
            planAccepted,
            ...recoveryPatchSummary,
            ...recoveryPatchProvenance,
            planSummary: readyPlanSummary,
            auditSummary,
            recoverySummary,
            executionSummary,
            stepResults,
            stoppedAt: index,
            failedTraceId: result.traceId,
            stepsRun: stepResults.length,
            serial: true,
            ...audit
          }
        });
      }
    }

    const recoverySummary = workflowRecoverySummary("none", {
      retryable: false
    });
    const executionSummary = workflowExecutionSummary("completed", steps.length, {
      stepsRun: stepResults.length,
      lastStep: asString(stepResults[stepResults.length - 1]?.tool)
    });
    const auditId = `audit_${randomUUID()}`;
    const auditSummary = workflowAuditSummary("written", {
      reason: "success",
      outcome: "success",
      willWrite: true,
      written: true,
      audit: { auditId }
    });
    const audit = await writeAuditRecord(this.env, {
      auditId,
      action: tool.name,
      capability: tool.capability,
      profile: resolveAutomationProfile(this.env),
      reason,
      summary: {
        outcome: "success",
        planId: currentPlanId,
        expectedPlanId: expectedPlanId || null,
        idempotencyKey: idempotencyKey || null,
        planAccepted,
        ...recoveryPatchSummary,
        ...recoveryPatchProvenance,
        planSummary: readyPlanSummary,
        auditSummary,
        recoverySummary,
        executionSummary,
        stepsRun: steps.length,
        stepResults
      }
    });

    const data = {
      planId: currentPlanId,
      expectedPlanId: expectedPlanId || null,
      idempotencyKey: idempotencyKey || null,
      planAccepted,
      stepsRun: steps.length,
      stepResults,
      planSummary: readyPlanSummary,
      auditSummary,
      recoverySummary,
      executionSummary,
      ...recoveryPatchSummary,
      ...recoveryPatchProvenance
    };
    if (workflowReplayKey.length > 0) {
      this.rememberCompletedIdempotencyRecord(workflowReplayKey, {
        planId: currentPlanId,
        data,
        sourceAuditId: asString(audit.auditId)
      });
    }

    return success(tool, startedAt, data, {
      evidence: {
        auditId: audit.auditId,
        auditPath: audit.auditPath,
        serial: true,
        maxSteps: WORKFLOW_MAX_STEPS,
        reason,
        automationProfile: resolveAutomationProfile(this.env),
        trustedFullAuto: isTrustedFullAuto(this.env),
        planId: currentPlanId,
        expectedPlanId: expectedPlanId || null,
        idempotencyKey: idempotencyKey || null,
        planAccepted,
        ...recoveryPatchSummary,
        ...recoveryPatchProvenance,
        planSummary: readyPlanSummary,
        auditSummary,
        recoverySummary,
        executionSummary,
        stepsRun: stepResults.length
      }
    });
  }

  private async auditQuery(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const auditId = asString(args.auditId).trim();
    const planIdFilter = asString(args.planId).trim();
    const idempotencyKeyFilter = asString(args.idempotencyKey).trim();
    const sourceAuditIdFilter = asString(args.sourceAuditId).trim();
    const recoveryPatchSourceAuditIdFilter = asString(args.recoveryPatchSourceAuditId).trim();
    const actionFilter = asString(args.action).trim();
    const outcomeFilter = asString(args.outcome).trim();
    const since = asString(args.since).trim();
    const includeSummary = args.includeSummary === true;
    const limit = asBoundedInteger(args.limit, 10, 1, 50);
    const maxScan = asBoundedInteger(args.maxScan, 200, 1, 1000);

    if (auditId && !isSafeAuditId(auditId)) {
      return failure(tool, startedAt, "validation_failed", "audit.query auditId is invalid.", "Use an auditId returned by auditSummary.auditId.", {
        evidence: { auditIdLength: auditId.length }
      });
    }
    for (const [filterName, filterValue] of [
      ["sourceAuditId", sourceAuditIdFilter],
      ["recoveryPatchSourceAuditId", recoveryPatchSourceAuditIdFilter]
    ] as const) {
      if (filterValue && !isSafeAuditId(filterValue)) {
        return failure(tool, startedAt, "validation_failed", `audit.query ${filterName} is invalid.`, "Use an audit id returned by auditSummary.auditId or sourceAuditId.", {
          evidence: { filterName, [`${filterName}Length`]: filterValue.length }
        });
      }
    }
    if (outcomeFilter && !["success", "failure"].includes(outcomeFilter)) {
      return failure(tool, startedAt, "validation_failed", "audit.query outcome is invalid.", "Use outcome=success or outcome=failure.", {
        evidence: { outcome: outcomeFilter }
      });
    }
    const sinceMs = since.length > 0 ? Date.parse(since) : null;
    if (sinceMs !== null && !Number.isFinite(sinceMs)) {
      return failure(tool, startedAt, "validation_failed", "audit.query since must be an ISO timestamp.", "Use an ISO timestamp such as 2026-05-30T00:00:00.000Z.", {
        evidence: { sinceLength: since.length, sincePreview: since.slice(0, 80) }
      });
    }
    if (includeSummary && !auditId) {
      return failure(tool, startedAt, "validation_failed", "audit.query includeSummary requires auditId.", "Query a specific auditId before requesting the stored compact summary.", {
        evidence: { includeSummary, nextInputPath: "auditId", nextInputFeasible: false }
      });
    }

    const auditDir = join(runtimeDir(this.env), "audit");
    const filters = {
      auditId,
      planId: planIdFilter,
      idempotencyKey: idempotencyKeyFilter,
      sourceAuditId: sourceAuditIdFilter,
      recoveryPatchSourceAuditId: recoveryPatchSourceAuditIdFilter,
      action: actionFilter,
      outcome: outcomeFilter,
      since: since || null
    };
    const matchFilters = {
      auditId,
      planId: planIdFilter,
      idempotencyKey: idempotencyKeyFilter,
      sourceAuditId: sourceAuditIdFilter,
      recoveryPatchSourceAuditId: recoveryPatchSourceAuditIdFilter,
      action: actionFilter,
      outcome: outcomeFilter,
      sinceMs
    };
    let auditDirPresent = true;
    let scannedCount = 0;
    let invalidRecordCount = 0;
    let unreadableRecordCount = 0;
    let candidateFiles: string[] = [];

    if (auditId) {
      candidateFiles = [join(auditDir, `${auditId}.json`)];
    } else {
      try {
        const dirents = await readdir(auditDir, { withFileTypes: true });
        const candidates: Array<{ file: string; mtimeMs: number }> = [];
        for (const dirent of dirents) {
          if (!dirent.isFile() || !dirent.name.endsWith(".json")) {
            continue;
          }
          const file = join(auditDir, dirent.name);
          try {
            const fileStat = await stat(file);
            candidates.push({ file, mtimeMs: fileStat.mtimeMs });
          } catch {
            unreadableRecordCount += 1;
          }
        }
        candidateFiles = candidates
          .sort((left, right) => right.mtimeMs - left.mtimeMs)
          .slice(0, maxScan)
          .map((candidate) => candidate.file);
      } catch (error) {
        const code = (error as { code?: string }).code;
        if (code === "ENOENT") {
          auditDirPresent = false;
        } else {
          return failure(tool, startedAt, "provider_unavailable", "audit.query could not read the audit directory.", "Check WINDOWS_CONTROL_MCP_RUNTIME_DIR permissions.", {
            provider: "audit",
            evidence: { auditDirPresent: false }
          });
        }
      }
    }

    const auditRecords: JsonObject[] = [];
    for (const file of candidateFiles) {
      if (auditRecords.length >= limit) {
        break;
      }
      let record: JsonObject;
      try {
        record = asObject(JSON.parse(await readFile(file, "utf8")));
        scannedCount += 1;
      } catch (error) {
        const code = (error as { code?: string }).code;
        if (auditId && code === "ENOENT") {
          scannedCount += 1;
        } else if (code === "ENOENT") {
          unreadableRecordCount += 1;
        } else {
          invalidRecordCount += 1;
        }
        continue;
      }
      if (!auditRecordMatches(record, matchFilters)) {
        continue;
      }
      auditRecords.push(compactAuditRecord(record, includeSummary));
    }

    auditRecords.sort((left, right) => Date.parse(asString(right.createdAt)) - Date.parse(asString(left.createdAt)));
    const createdAts = auditRecords.map((record) => asString(record.createdAt)).filter((value) => value.length > 0);
    const warnings = [
      ...(invalidRecordCount > 0 ? [`Skipped ${invalidRecordCount} invalid audit record(s).`] : []),
      ...(unreadableRecordCount > 0 ? [`Skipped ${unreadableRecordCount} unreadable audit record(s).`] : [])
    ];

    return success(tool, startedAt, {
      auditDirPresent,
      auditDir,
      filters,
      limit,
      maxScan,
      includeSummary,
      scannedCount,
      invalidRecordCount,
      unreadableRecordCount,
      auditRecordCount: auditRecords.length,
      latestCreatedAt: createdAts[0] ?? null,
      oldestCreatedAt: createdAts[createdAts.length - 1] ?? null,
      auditRecords
    }, {
      provider: "audit",
      warnings,
      evidence: {
        auditDirPresent,
        limit,
        maxScan,
        includeSummary,
        scannedCount,
        invalidRecordCount,
        unreadableRecordCount,
        auditRecordCount: auditRecords.length,
        automationProfile: resolveAutomationProfile(this.env)
      }
    });
  }

  private async maaRun(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    if (!isTrustedFullAuto(this.env) && !includesImpact(args, "maaPipelineTask") && !includesImpact(args, "appAutomation")) {
      return failure(tool, startedAt, "intrusive_ack_required", "maa.run requires expectedImpact to include maaPipelineTask or appAutomation.", "Add the required expectedImpact after reviewing the automation scope.", {
        provider: "maa",
        evidence: { requiredImpact: ["maaPipelineTask", "appAutomation"] }
      });
    }

    try {
      const pipeline = await runMaaPipeline(args, this.env);
      const reason = asString(args.reason, isTrustedFullAuto(this.env) ? fullAutoReason(tool, this.env) : "");
      const audit = await writeAuditRecord(this.env, {
        action: tool.name,
        capability: tool.capability,
        profile: resolveAutomationProfile(this.env),
        reason,
        summary: {
          dryRun: pipeline.dryRun,
          execute: pipeline.execute,
          actionCount: pipeline.actionCount,
          blockedActions: pipeline.blockedActions,
          mode: pipeline.mode ?? "unknown"
        }
      });
      return success(tool, startedAt, {
        pipeline
      }, {
        provider: "maa",
        evidence: {
          auditId: audit.auditId,
          auditPath: audit.auditPath,
          dryRun: pipeline.dryRun,
          execute: pipeline.execute,
          actionCount: pipeline.actionCount,
          blockedActions: pipeline.blockedActions,
          mode: pipeline.mode ?? "unknown",
          automationProfile: resolveAutomationProfile(this.env),
          trustedFullAuto: isTrustedFullAuto(this.env)
        }
      });
    } catch (error) {
      const code = providerErrorCode(error, "provider_unavailable");
      return failure(tool, startedAt, code, error instanceof Error ? error.message : String(error), "Use a safe Maa pipeline, provide a target window handle for execution, or configure the Maa provider.", {
        provider: "maa",
        evidence: providerErrorEvidence(error)
      });
    }
  }

  private optionalNotImplemented(tool: ToolDefinition, startedAt: number, message: string): ToolResult {
    return failure(tool, startedAt, "provider_unavailable", message, "Use provider.health to confirm the required provider, then enable the capability in a trusted profile.", {
      evidence: { gated: true }
    });
  }

  private intrusiveBlocked(tool: ToolDefinition, startedAt: number, args: JsonObject): ToolResult {
    const requiredImpact = requiredIntrusiveImpact(tool);
    if (!isTrustedFullAuto(this.env) && !includesImpact(args, requiredImpact)) {
      return failure(tool, startedAt, "intrusive_ack_required", `${tool.name} requires expectedImpact to include ${requiredImpact}.`, "Add the required expectedImpact after reviewing the visible side effect.", {
        evidence: { requiredImpact }
      });
    }
    return failure(tool, startedAt, "provider_unavailable", `${tool.name} is acknowledged but no intrusive provider is active.`, "Start the native host provider in a trusted profile.", {
      evidence: { requiredImpact, trustedFullAuto: isTrustedFullAuto(this.env) }
    });
  }

  private isWorkflowSystemTool(name: string): boolean {
    return isWorkflowSystemToolName(name);
  }

  private isWorkflowPhysicalInputTool(name: string): boolean {
    return isWorkflowPhysicalInputToolName(name);
  }

  private getLiveSession(sessionId: string): Session | null {
    const session = this.sessions.get(sessionId);
    if (!session) {
      return null;
    }
    if (session.expiresAt <= nowMs()) {
      this.sessions.delete(sessionId);
      return null;
    }
    return session;
  }

  private async safeWindowSummary(limit: number): Promise<JsonObject[]> {
    try {
      const host = await hostWindowList(limit, false, this.env);
      return Array.isArray(host.windows) ? host.windows as JsonObject[] : [];
    } catch {
      // PowerShell fallback keeps observe.start lightweight before host build.
    }
    try {
      return await listWindows(limit, false);
    } catch {
      return [];
    }
  }

  private async captureWithBestProvider(artifactPath: string, windowHandleHash: string, targetId: string): Promise<JsonObject> {
    if (targetId.startsWith("dom:")) {
      const target = this.resolvedTargets.get(targetId);
      if (!target) {
        throw new HostExecProbeError("stale_target", "DOM screenshot target was not found in the runtime cache.", {
          ok: false,
          code: "stale_target",
          message: "DOM screenshot target was not found in the runtime cache."
        });
      }
      return await domCapture(this.env, target, artifactPath);
    }
    if (targetId.startsWith("maa:")) {
      const target = this.resolvedTargets.get(targetId);
      if (!target) {
        throw new HostExecProbeError("stale_target", "Maa screenshot target was not found in the runtime cache.", {
          ok: false,
          code: "stale_target",
          message: "Maa screenshot target was not found in the runtime cache."
        });
      }
      return await maaCapture(target, artifactPath, this.env);
    }
    if (!windowHandleHash) {
      throw new HostExecProbeError("validation_failed", "Window screenshot capture requires a target with windowHandleHash or an explicit windowHandleHash.", {
        ok: false,
        code: "validation_failed",
        message: "Window screenshot capture requires a target with windowHandleHash or an explicit windowHandleHash."
      });
    }
    return await hostScreenshotCapture(artifactPath, windowHandleHash, this.env);
  }

  private rememberTarget(target: JsonObject): void {
    const targetId = typeof target.targetId === "string" ? target.targetId : "";
    if (targetId) {
      this.resolvedTargets.set(targetId, target);
    }
  }

  private normalizeUiaTarget(target: JsonObject, query: JsonObject): JsonObject {
    const runtimeIdHash = asString(target.runtimeIdHash);
    const targetId = asString(target.targetId, runtimeIdHash ? `uia:${runtimeIdHash}` : `uia:${randomUUID()}`);
    const scopedWindowHandleHash = asString(target.windowHandleHash) || asString(query.windowHandleHash);
    const actionQuery: JsonObject = {
      name: target.name ?? query.name,
      automationId: target.automationId ?? query.automationId,
      controlType: target.controlType ?? query.controlType,
      className: target.className ?? query.className,
      windowHandleHash: scopedWindowHandleHash || undefined,
      runtimeIdHash: target.runtimeIdHash
    };

    return {
      ...target,
      targetId,
      captureReliable: scopedWindowHandleHash.length > 0,
      targetScope: target.targetScope ?? (scopedWindowHandleHash ? "window" : "foreground-or-root"),
      query: Object.fromEntries(Object.entries(actionQuery).filter(([, value]) => value !== undefined && value !== null && value !== ""))
    };
  }

  private uiaClickEligible(target: JsonObject): boolean {
    const patterns = asStringArray(target.supportedPatterns);
    return patterns.some((pattern) => ["Invoke", "SelectionItem", "ExpandCollapse"].includes(pattern));
  }

  private hasUiaSelector(query: JsonObject): boolean {
    return ["name", "automationId", "controlType", "className"].some((field) => asString(query[field]).trim().length > 0);
  }

  private async domProviderStatus(): Promise<ProviderStatus> {
    if (!isDomProviderEnabled(this.env)) {
      return {
        provider: "dom",
        status: "disabled",
        latencyMs: 0,
        warnings: ["DOM provider is disabled by default."],
        evidence: { endpointConfigured: Boolean(this.env.WINDOWS_CONTROL_MCP_CDP_ENDPOINT), automationProfile: resolveAutomationProfile(this.env) }
      };
    }

    const started = nowMs();
    try {
      const health = await domHealth(this.env);
      return {
        provider: "dom",
        status: "available",
        latencyMs: nowMs() - started,
        warnings: [],
        evidence: health
      };
    } catch (error) {
      return {
        provider: "dom",
        status: "unavailable",
        latencyMs: nowMs() - started,
        warnings: [error instanceof Error ? error.message : String(error)],
        evidence: {
          endpointConfigured: Boolean(this.env.WINDOWS_CONTROL_MCP_CDP_ENDPOINT),
          automationProfile: resolveAutomationProfile(this.env)
        }
      };
    }
  }

  private async maaProviderStatus(): Promise<ProviderStatus> {
    const status = await maaHealth(this.env);
    return {
      provider: "maa",
      status: ["available", "disabled", "unavailable", "warning"].includes(asString(status.status))
        ? asString(status.status) as ProviderStatus["status"]
        : "warning",
      latencyMs: asNumber(status.latencyMs, 0),
      warnings: asStringArray(status.warnings),
      evidence: {
        ...asObject(status.evidence),
        pipelineEnabled: isToolEnabled(TOOL_BY_NAME.get("maa.run")!, this.env),
        lowImpactActionEnabled: isMaaLowImpactActionEnabled(this.env),
        automationProfile: resolveAutomationProfile(this.env)
      }
    };
  }
}
