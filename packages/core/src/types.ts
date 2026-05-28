export type JsonObject = Record<string, unknown>;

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

export type ToolErrorCode =
  | "capability_disabled"
  | "intrusive_ack_required"
  | "intrusive_fallback_required"
  | "permission_boundary"
  | "target_not_found"
  | "stale_target"
  | "provider_unavailable"
  | "budget_exceeded"
  | "validation_failed";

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
  evidence: JsonObject;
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

export type ProviderStatus = {
  provider: string;
  status: "available" | "disabled" | "unavailable" | "warning";
  latencyMs: number;
  warnings: string[];
  evidence: JsonObject;
};

export type RuntimeEnv = Record<string, string | undefined>;
