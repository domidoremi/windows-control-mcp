import { providerErrorCode, windowsHostProviderErrorEvidence } from "./provider-error.js";
import { failure } from "./result.js";
import { isTrustedFullAuto, resolveAutomationProfile } from "./tool-catalog.js";
import type { JsonObject, RuntimeEnv, ToolDefinition, ToolResult } from "./types.js";
import { windowsHostStatusEvidence } from "./windows-host-status.js";

export function windowsHostActionFailure(tool: ToolDefinition, startedAt: number, error: unknown, nextAction: string, evidence: JsonObject): ToolResult {
  const code = providerErrorCode(error, "provider_unavailable");
  return failure(tool, startedAt, code, error instanceof Error ? error.message : String(error), nextAction, {
    provider: "windows-host",
    evidence: {
      ...evidence,
      ...windowsHostProviderErrorEvidence(error)
    }
  });
}

export function windowsHostActionSuccessEvidence(action: JsonObject, env: RuntimeEnv, evidence: JsonObject): JsonObject {
  return {
    mode: action.mode ?? "exec-probe",
    ...evidence,
    trustedFullAuto: isTrustedFullAuto(env),
    automationProfile: resolveAutomationProfile(env),
    ...windowsHostStatusEvidence(action)
  };
}
