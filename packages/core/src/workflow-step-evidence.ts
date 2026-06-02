import type { JsonObject, ToolResult } from "./types.js";

export function workflowStepEvidence(result: ToolResult): JsonObject {
  const evidence = result.evidence;
  const data = result.data ?? {};
  const summary: JsonObject = {};
  for (const [key, value] of Object.entries({
    artifactRef: evidence.artifactRef ?? data.artifactRef,
    artifactPath: evidence.artifactPath ?? data.artifactPath,
    bytes: evidence.bytes ?? data.bytes,
    targetId: evidence.targetId,
    route: evidence.route,
    mode: evidence.mode,
    captureMethod: evidence.captureMethod ?? data.captureMethod,
    windowState: evidence.windowState ?? data.windowState,
    pointerMoved: evidence.pointerMoved,
    pointerClicked: evidence.pointerClicked,
    foregroundChanged: evidence.foregroundChanged,
    restoreRecommended: evidence.restoreRecommended,
    restoreApplied: evidence.restoreApplied,
    boundsChanged: evidence.boundsChanged,
    keyboardInput: evidence.keyboardInput,
    valueLength: evidence.valueLength,
    textLength: evidence.textLength,
    windowsStatus: evidence.windowsStatus,
    windowsStatusReason: evidence.windowsStatusReason,
    captureReliable: evidence.captureReliable,
    fallbackRequired: evidence.fallbackRequired,
    errorCode: result.error?.code ?? null
  })) {
    if (value !== undefined && value !== null) {
      summary[key] = value;
    }
  }
  if (typeof evidence.auditPath === "string" && evidence.auditPath.length > 0) {
    summary.auditPathPresent = true;
  }
  return summary;
}
