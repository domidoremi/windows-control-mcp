import { randomUUID } from "node:crypto";

import type { JsonObject, ToolDefinition, ToolErrorCode, ToolResult } from "./types.js";

export function nowMs(): number {
  return Date.now();
}

export function traceId(): string {
  return randomUUID();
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
