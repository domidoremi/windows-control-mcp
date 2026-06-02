import { join } from "node:path";

import {
  AUTOMATION_PROFILE_NAMES,
  DEFAULT_TOOL_NAMES,
  HIDDEN_TOOL_NAMES,
  isToolEnabledByProfile,
  isTrustedFullAuto,
  listAutomationProfileToolNames,
  listEnvGatedToolNames,
  resolveAutomationProfile,
  type AutomationProfile
} from "./tool-catalog.js";
import type { JsonObject, RuntimeEnv, ToolDefinition } from "./types.js";

export const RESPONSE_CONTROL_ARG_KEYS = new Set(["evidenceLevel", "maxOutputTokens"]);
export const AUDIT_REQUIRED_TOOL_NAMES = ["exec.run", "admin.request", "workflow.run", "maa.run"] as const;
export const INTERNAL_QUERY_TOOL_NAMES = ["audit.query"] as const;
export const EXPLICIT_ENV_ONLY_TOOL_NAMES = ["audit.query"] as const;
export const DEFAULT_HOST_TRANSPORT = "named-pipe";
export const PHYSICAL_INPUT_TOOL_NAMES = new Set(["input.type", "input.key", "pointer.move", "pointer.click"]);
export const SYSTEM_EXECUTION_TOOL_NAMES = new Set(["exec.run", "admin.request"]);
export const WORKFLOW_MAX_STEPS = 20;
export const WORKFLOW_ALLOWLIST = new Set([
  ...DEFAULT_TOOL_NAMES,
  "clipboard.set",
  "window.focus",
  "window.restore",
  "action.setValue",
  "action.select",
  "dom.find",
  "input.type",
  "input.key",
  "pointer.move",
  "pointer.click",
  "exec.run",
  "admin.request",
  "audit.query",
  "maa.run"
]);

function asObject(value: unknown): JsonObject {
  return value && typeof value === "object" && !Array.isArray(value) ? value as JsonObject : {};
}

function asStringArray(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : [];
}

export function stripResponseControlArgs(args: JsonObject): JsonObject {
  const sanitized: JsonObject = {};
  for (const [key, value] of Object.entries(args)) {
    if (!RESPONSE_CONTROL_ARG_KEYS.has(key)) {
      sanitized[key] = value;
    }
  }
  return sanitized;
}

export function stripWorkflowStepResponseControlArgs(step: unknown): JsonObject {
  const stepObject = asObject(step);
  const argumentsObject = asObject(stepObject.arguments);
  return {
    ...stepObject,
    arguments: stripResponseControlArgs(argumentsObject)
  };
}

export function resolveProfileSource(env: RuntimeEnv): string {
  if (env.WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO === "1") {
    return "WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO";
  }
  if (typeof env.WINDOWS_CONTROL_MCP_PROFILE === "string" && env.WINDOWS_CONTROL_MCP_PROFILE.length > 0) {
    return "WINDOWS_CONTROL_MCP_PROFILE";
  }
  return "manual-default";
}

export function usesLegacyProfileAlias(env: RuntimeEnv): boolean {
  return env.WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO === "1"
    || env.WINDOWS_CONTROL_MCP_PROFILE?.toLowerCase() === "full-auto";
}

export function isExplicitEnvOnlyToolName(name: string): boolean {
  return (EXPLICIT_ENV_ONLY_TOOL_NAMES as readonly string[]).includes(name);
}

export function isProfileGateableToolName(name: string): boolean {
  return AUTOMATION_PROFILE_NAMES.some((profile) => listAutomationProfileToolNames(profile).includes(name));
}

export function listProfileGateProfiles(name: string): AutomationProfile[] {
  return AUTOMATION_PROFILE_NAMES.filter((profile) => listAutomationProfileToolNames(profile).includes(name));
}

export function profileGateManifest(profile: AutomationProfile): JsonObject {
  const enabledHiddenTools = listAutomationProfileToolNames(profile);
  return {
    profile,
    profileGateToolScope: "profile-gateable-hidden-tools",
    toolCount: DEFAULT_TOOL_NAMES.length + enabledHiddenTools.length,
    enabledHiddenToolCount: enabledHiddenTools.length,
    enabledHiddenTools,
    excludedExplicitEnvOnlyToolCount: EXPLICIT_ENV_ONLY_TOOL_NAMES.length,
    excludedExplicitEnvOnlyTools: [...EXPLICIT_ENV_ONLY_TOOL_NAMES],
    acknowledgementWaived: profile !== "manual",
    physicalInputFallback: enabledHiddenTools.some((name) => PHYSICAL_INPUT_TOOL_NAMES.has(name)),
    systemExecution: enabledHiddenTools.some((name) => SYSTEM_EXECUTION_TOOL_NAMES.has(name)),
    workflowExecution: enabledHiddenTools.includes("workflow.run"),
    maaPipeline: enabledHiddenTools.includes("maa.run"),
    allProfileGateableHiddenTools: enabledHiddenTools.length === HIDDEN_TOOL_NAMES.length,
    allHiddenTools: enabledHiddenTools.length === HIDDEN_TOOL_NAMES.length
  };
}

export function buildPolicyManifest(env: RuntimeEnv, visibleTools: string[], enabledOptionalTools: string[]): JsonObject {
  const automationProfile = resolveAutomationProfile(env);
  const auditRequiredVisibleTools = AUDIT_REQUIRED_TOOL_NAMES.filter((name) => visibleTools.includes(name));
  const profileGates = AUTOMATION_PROFILE_NAMES.map((profile) => profileGateManifest(profile));
  return {
    automationProfile,
    profileSource: resolveProfileSource(env),
    legacyProfileAlias: usesLegacyProfileAlias(env),
    trustedFullAuto: isTrustedFullAuto(env),
    acknowledgementWaived: automationProfile !== "manual",
    policyMode: automationProfile === "manual" ? "manual-gated" : "profile-automation",
    publicSurface: "default-lightweight",
    defaultEvidenceLevel: "summary",
    outputBudgetHint: "maxOutputTokens",
    responseControlArgs: [...RESPONSE_CONTROL_ARG_KEYS],
    responseControlArgsExcludedFromPlanIdentity: true,
    planIdentityExcludedArgs: [...RESPONSE_CONTROL_ARG_KEYS],
    publicToolCount: DEFAULT_TOOL_NAMES.length,
    hiddenToolScope: "profile-gateable-hidden-tools",
    visibleToolCount: visibleTools.length,
    hiddenToolCount: HIDDEN_TOOL_NAMES.length,
    hiddenTools: [...HIDDEN_TOOL_NAMES],
    enabledOptionalToolCount: enabledOptionalTools.length,
    enabledOptionalTools,
    defaultClosedLoopTools: ["automation.step"],
    workflowTools: ["workflow.run"],
    auditRequiredToolCount: AUDIT_REQUIRED_TOOL_NAMES.length,
    auditRequiredTools: [...AUDIT_REQUIRED_TOOL_NAMES],
    auditRequiredVisibleToolCount: auditRequiredVisibleTools.length,
    auditRequiredVisibleTools,
    internalQueryToolCount: INTERNAL_QUERY_TOOL_NAMES.length,
    internalQueryTools: [...INTERNAL_QUERY_TOOL_NAMES],
    explicitEnvOnlyToolCount: EXPLICIT_ENV_ONLY_TOOL_NAMES.length,
    explicitEnvOnlyTools: [...EXPLICIT_ENV_ONLY_TOOL_NAMES],
    envGatedToolCount: listEnvGatedToolNames().length,
    envGatedTools: listEnvGatedToolNames(),
    hostTransport: env.WINDOWS_CONTROL_MCP_HOST_TRANSPORT ?? DEFAULT_HOST_TRANSPORT,
    agentAutoStart: false,
    heavyProvidersStarted: false,
    targetBindingRequired: true,
    screenshotTargetRequired: true,
    clipboardTextOptIn: true,
    argvOnlyExec: true,
    silentTargetFallbackAllowed: false,
    currentProfileGate: profileGateManifest(automationProfile),
    profileGateCount: profileGates.length,
    profileGates
  };
}

export function includesImpact(args: JsonObject, impact: string): boolean {
  return asStringArray(args.expectedImpact).includes(impact);
}

export function isIntrusive(tool: ToolDefinition): boolean {
  return tool.risk === "intrusive" || tool.risk === "exec" || tool.risk === "admin" || tool.risk === "workflow";
}

export function fullAutoReason(tool: ToolDefinition, env: RuntimeEnv): string {
  return `${resolveAutomationProfile(env)} profile: ${tool.name}`;
}

export function isWorkflowPhysicalInputToolName(name: string): boolean {
  return PHYSICAL_INPUT_TOOL_NAMES.has(name);
}

export function isWorkflowSystemToolName(name: string): boolean {
  return name === "exec.run" || name === "admin.request" || name === "maa.run";
}

export function runtimeDir(env: RuntimeEnv): string {
  return env.WINDOWS_CONTROL_MCP_RUNTIME_DIR
    ?? join(env.LOCALAPPDATA ?? process.cwd(), "WindowsControlMcp");
}

export function isToolProfileAcknowledgementWaived(tool: ToolDefinition, env: RuntimeEnv): boolean {
  return isToolEnabledByProfile(tool, env);
}
