export type JsonObject = Record<string, unknown>;

export type EvidenceLevel = "summary" | "standard" | "debug";

export type JsonSchema = {
  type: "object";
  properties?: Record<string, unknown>;
  required?: string[];
  additionalProperties?: boolean;
};

export type ToolRisk =
  | "read"
  | "observe"
  | "low-impact"
  | "optional"
  | "intrusive"
  | "admin"
  | "exec"
  | "workflow";

export type ToolDefinition = {
  name: string;
  title: string;
  description: string;
  capability: string;
  provider: string;
  risk: ToolRisk;
  defaultVisible: boolean;
  enableEnv?: string;
  inputSchema: JsonSchema;
};

export const TOOL_ERROR_CODES = [
  "capability_disabled",
  "intrusive_ack_required",
  "intrusive_fallback_required",
  "permission_boundary",
  "target_not_found",
  "stale_target",
  "provider_unavailable",
  "budget_exceeded",
  "verification_failed",
  "validation_failed",
  "internal_error"
] as const;

export type ToolErrorCode = typeof TOOL_ERROR_CODES[number];

export type ToolError = {
  code: ToolErrorCode;
  message: string;
  capability: string;
  provider: string;
  recoverable: boolean;
  nextAction: string;
};

export type ToolResult<TData extends JsonObject = JsonObject> = {
  ok: boolean;
  capability: string;
  provider: string;
  durationMs: number;
  traceId: string;
  stalenessMs: number | null;
  warnings: string[];
  warningCount?: number;
  outputBudget?: {
    evidenceLevel: EvidenceLevel;
    payloadBytes: number;
    estimatedTokens: number;
    estimateMethod: "utf8-json-bytes-div-4";
    dataIncluded: boolean;
    summaryBytes: number;
    evidenceBytes: number;
    dataBytes: number;
    errorBytes: number;
    warningBytes: number;
    warningCount: number;
    requestedMaxTokens?: number;
    status: "within-budget" | "over-budget" | "not-requested";
    recommendedEvidenceLevel: EvidenceLevel;
    canReduceEvidenceLevel: boolean;
    minimumEvidenceLevelReached: boolean;
  };
  evidence: JsonObject;
  evidenceLevel?: EvidenceLevel;
  summary?: JsonObject;
  data?: TData;
  error?: ToolError;
};

export type CapabilityState = {
  capability: string;
  enabled: boolean;
  defaultVisible: boolean;
  enableEnv?: string;
  tools: string[];
  risk: ToolRisk;
};

export type WindowsHostStatus =
  | "available"
  | "permission_denied"
  | "host_unreachable"
  | "timeout"
  | "unsupported"
  | "unavailable";

export type ProviderStatus = {
  provider: string;
  status: "available" | "disabled" | "unavailable" | "warning";
  windowsStatus?: WindowsHostStatus;
  latencyMs: number;
  warnings: string[];
  evidence: JsonObject;
  actionHint?: JsonObject;
};

export type RuntimeEnv = Record<string, string | undefined>;
