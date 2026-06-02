import type { JsonObject, ProviderStatus, RuntimeEnv, WindowsHostStatus } from "./types.js";

const WINDOWS_HOST_STATUSES = new Set<WindowsHostStatus>([
  "available",
  "permission_denied",
  "host_unreachable",
  "timeout",
  "unsupported",
  "unavailable"
]);

export function asWindowsHostStatus(value: unknown, fallback: WindowsHostStatus): WindowsHostStatus {
  return typeof value === "string" && WINDOWS_HOST_STATUSES.has(value as WindowsHostStatus)
    ? value as WindowsHostStatus
    : fallback;
}

export function windowsHostStatusFromCode(code: unknown): WindowsHostStatus {
  switch (code) {
    case "permission_boundary":
      return "permission_denied";
    case "provider_unavailable":
      return "unavailable";
    case "validation_failed":
      return "unsupported";
    default:
      return "available";
  }
}

export function windowsHostStatusFromTransportError(error: unknown): WindowsHostStatus {
  const message = error instanceof Error ? error.message : String(error);
  const lower = message.toLowerCase();
  if (lower.includes("timed out") || lower.includes("timeout")) {
    return "timeout";
  }
  if (lower.includes("not built") || lower.includes("not found") || lower.includes("not configured")) {
    return "unavailable";
  }
  if (lower.includes("eacces") || lower.includes("access is denied") || lower.includes("permission")) {
    return "permission_denied";
  }
  if (lower.includes("unsupported")) {
    return "unsupported";
  }
  if (lower.includes("named pipe") || lower.includes("pipe") || lower.includes("process exited") || lower.includes("not running") || lower.includes("connect")) {
    return "host_unreachable";
  }
  return "unavailable";
}

export function windowsHostStatusReason(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export function withWindowsHostStatus(payload: JsonObject): JsonObject {
  const fallback = payload.ok === false
    ? windowsHostStatusFromCode(payload.code)
    : "available";
  return {
    ...payload,
    windowsStatus: asWindowsHostStatus(payload.windowsStatus, fallback)
  };
}

export function windowsHostStatusEvidence(payload: JsonObject, fallback: WindowsHostStatus = "available"): JsonObject {
  const evidence: JsonObject = {
    windowsStatus: asWindowsHostStatus(payload.windowsStatus, fallback)
  };
  if (typeof payload.windowsStatusReason === "string" && payload.windowsStatusReason.length > 0) {
    evidence.windowsStatusReason = payload.windowsStatusReason;
  }
  return evidence;
}

export function windowsHostErrorEvidence(error: unknown): JsonObject {
  const payload = error && typeof error === "object" && !Array.isArray(error)
    ? (error as { payload?: unknown }).payload
    : null;
  if (payload && typeof payload === "object" && !Array.isArray(payload)) {
    return {
      ...payload as JsonObject,
      ...windowsHostStatusEvidence(payload as JsonObject, "unavailable")
    };
  }
  return {
    windowsStatus: "unavailable",
    windowsStatusReason: windowsHostStatusReason(error)
  };
}

export function createWindowsHostProviderStatus(input: {
  env: RuntimeEnv;
  hostBuilt: boolean;
  hostSupported: boolean;
}): ProviderStatus {
  const windowsStatus: WindowsHostStatus = input.hostSupported
    ? input.hostBuilt ? "available" : "unavailable"
    : "unsupported";
  return {
    provider: "windows-host",
    status: windowsStatus === "available" ? "available" : "warning",
    windowsStatus,
    latencyMs: 0,
    warnings: windowsStatus === "available"
      ? ["Native .NET host exec-probe is available; named-pipe server mode is implemented and smoke-tested."]
      : windowsStatus === "unsupported"
        ? ["Native .NET host requires win32 platform."]
        : ["Native .NET host exec-probe is not built; using lightweight probes where possible."],
    evidence: {
      transport: input.env.WINDOWS_CONTROL_MCP_HOST_TRANSPORT ?? "named-pipe",
      windowsStatus
    }
  };
}
