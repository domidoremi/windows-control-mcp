import { MaaProviderError } from "@windows-control-mcp/maa-provider";

import { DomProviderError } from "./dom-provider.js";
import { HostExecProbeError } from "./host-exec-probe.js";
import { windowsHostErrorEvidence } from "./windows-host-status.js";
import { TOOL_ERROR_CODES, type JsonObject, type ToolResult } from "./types.js";

export type RuntimeToolErrorCode = NonNullable<ToolResult["error"]>["code"];

const TOOL_ERROR_CODE_SET = new Set<RuntimeToolErrorCode>(TOOL_ERROR_CODES);

export function isToolErrorCode(code: unknown): code is RuntimeToolErrorCode {
  return typeof code === "string" && TOOL_ERROR_CODE_SET.has(code as RuntimeToolErrorCode);
}

export function providerErrorCode(error: unknown, fallback: RuntimeToolErrorCode): RuntimeToolErrorCode {
  if (
    (error instanceof HostExecProbeError || error instanceof DomProviderError || error instanceof MaaProviderError)
    && isToolErrorCode(error.code)
  ) {
    return error.code;
  }
  return fallback;
}

export function providerErrorEvidence(error: unknown, fallback: JsonObject = {}): JsonObject {
  if (error instanceof HostExecProbeError) {
    return windowsHostErrorEvidence(error);
  }
  if (error instanceof DomProviderError || error instanceof MaaProviderError) {
    return error.evidence;
  }
  return fallback;
}

export function windowsHostProviderErrorEvidence(error: unknown): JsonObject {
  return windowsHostErrorEvidence(error);
}

export function captureFailureProvider(error: unknown, targetId: string): string {
  if (error instanceof MaaProviderError) {
    return "maa";
  }
  if (targetId.startsWith("dom:")) {
    return "dom";
  }
  return "capture-router";
}
