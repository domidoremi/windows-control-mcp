import type { CapabilityState, JsonSchema, RuntimeEnv, ToolDefinition } from "./types.js";

export const DEFAULT_TOOL_NAMES = [
  "health",
  "capabilities.list",
  "provider.health",
  "observe.start",
  "observe.snapshot",
  "observe.events",
  "observe.stop",
  "target.resolve",
  "target.preview",
  "action.click",
  "action.scroll",
  "screenshot.capture",
  "window.list",
  "window.active",
  "clipboard.get"
] as const;

export const HIDDEN_TOOL_NAMES = [
  "clipboard.set",
  "window.focus",
  "window.restore",
  "input.type",
  "input.key",
  "pointer.move",
  "pointer.click",
  "exec.run",
  "admin.request",
  "maa.run",
  "workflow.run",
  "dom.find",
  "action.setValue",
  "action.select"
] as const;

const objectSchema = (
  properties: Record<string, unknown> = {},
  required: string[] = []
): JsonSchema => ({
  type: "object",
  properties,
  required,
  additionalProperties: false
});

const stringEnum = (values: string[]) => ({ type: "string", enum: values });

const boundsSchema = {
  type: "object",
  properties: {
    left: { type: "number" },
    top: { type: "number" },
    width: { type: "number", minimum: 0 },
    height: { type: "number", minimum: 0 }
  },
  required: ["left", "top", "width", "height"],
  additionalProperties: false
};

const expectedImpactSchema = {
  type: "array",
  items: { type: "string" },
  default: []
};

export const TOOL_CATALOG: ToolDefinition[] = [
  {
    name: "health",
    title: "Health",
    description: "Return MCP adapter health without starting the agent or heavy providers.",
    capability: "core.health",
    provider: "core",
    risk: "read",
    defaultVisible: true,
    inputSchema: objectSchema()
  },
  {
    name: "capabilities.list",
    title: "List Capabilities",
    description: "List default and optional capabilities, gates, visible tools, and risk levels.",
    capability: "core.capabilities",
    provider: "core",
    risk: "read",
    defaultVisible: true,
    inputSchema: objectSchema({ includeHidden: { type: "boolean", default: false } })
  },
  {
    name: "provider.health",
    title: "Provider Health",
    description: "Return provider health for core, PowerShell probe, agent, host, Maa, and DOM providers.",
    capability: "provider.health",
    provider: "core",
    risk: "read",
    defaultVisible: true,
    inputSchema: objectSchema({
      providers: {
        type: "array",
        items: { type: "string" },
        description: "Optional provider names to filter."
      }
    })
  },
  {
    name: "observe.start",
    title: "Start Observation",
    description: "Create a bounded in-memory observation session without screenshot, OCR, or full UIA scan.",
    capability: "observe.session",
    provider: "core",
    risk: "observe",
    defaultVisible: true,
    inputSchema: objectSchema({
      ttlMs: { type: "number", minimum: 1000, maximum: 1800000, default: 300000 },
      hints: { type: "object", additionalProperties: true },
      includeWindowSummary: { type: "boolean", default: true }
    })
  },
  {
    name: "observe.snapshot",
    title: "Observation Snapshot",
    description: "Read incremental observation state for a session.",
    capability: "observe.session",
    provider: "core",
    risk: "observe",
    defaultVisible: true,
    inputSchema: objectSchema({ sessionId: { type: "string" } }, ["sessionId"])
  },
  {
    name: "observe.events",
    title: "Observation Events",
    description: "Read bounded observation events from a cursor.",
    capability: "observe.session",
    provider: "core",
    risk: "observe",
    defaultVisible: true,
    inputSchema: objectSchema({
      sessionId: { type: "string" },
      cursor: { type: "number", minimum: 0, default: 0 },
      limit: { type: "number", minimum: 1, maximum: 100, default: 25 }
    }, ["sessionId"])
  },
  {
    name: "observe.stop",
    title: "Stop Observation",
    description: "Release an observation session and its bounded buffers.",
    capability: "observe.session",
    provider: "core",
    risk: "observe",
    defaultVisible: true,
    inputSchema: objectSchema({ sessionId: { type: "string" } }, ["sessionId"])
  },
  {
    name: "target.resolve",
    title: "Resolve Target",
    description: "Resolve UIA, DOM, OCR, image, guarded point, or window-region targets with evidence.",
    capability: "target.resolve",
    provider: "resolver",
    risk: "observe",
    defaultVisible: true,
    inputSchema: objectSchema({
      kind: stringEnum(["uia", "dom", "text", "image", "window-region", "point"]),
      query: { type: "object", additionalProperties: true },
      bounds: boundsSchema,
      guardBounds: boundsSchema,
      sessionId: { type: "string" },
      timeoutMs: { type: "number", minimum: 50, maximum: 5000, default: 800 }
    }, ["kind"])
  },
  {
    name: "target.preview",
    title: "Preview Target",
    description: "Return read-only target preview evidence without executing an action.",
    capability: "target.preview",
    provider: "resolver",
    risk: "observe",
    defaultVisible: true,
    inputSchema: objectSchema({
      targetId: { type: "string" },
      includeScreenshot: { type: "boolean", default: false }
    }, ["targetId"])
  },
  {
    name: "action.click",
    title: "Click Target",
    description: "Execute a low-impact semantic click when available; otherwise return an explicit fallback error.",
    capability: "action.click",
    provider: "action-router",
    risk: "low-impact",
    defaultVisible: true,
    inputSchema: objectSchema({
      targetId: { type: "string" },
      timeoutMs: { type: "number", minimum: 50, maximum: 5000, default: 800 },
      acknowledgeIntrusive: { type: "boolean", default: false },
      expectedImpact: expectedImpactSchema,
      reason: { type: "string" }
    }, ["targetId"])
  },
  {
    name: "action.scroll",
    title: "Scroll Target",
    description: "Execute a low-impact semantic scroll when available; otherwise return an explicit fallback error.",
    capability: "action.scroll",
    provider: "action-router",
    risk: "low-impact",
    defaultVisible: true,
    inputSchema: objectSchema({
      targetId: { type: "string" },
      direction: stringEnum(["up", "down", "left", "right"]),
      amount: { type: "number", minimum: 1, maximum: 20, default: 3 },
      timeoutMs: { type: "number", minimum: 50, maximum: 5000, default: 800 },
      acknowledgeIntrusive: { type: "boolean", default: false },
      expectedImpact: expectedImpactSchema,
      reason: { type: "string" }
    }, ["targetId", "direction"])
  },
  {
    name: "screenshot.capture",
    title: "Capture Screenshot",
    description: "Capture screenshot evidence through configured low-impact providers with reliability metadata.",
    capability: "screenshot.capture",
    provider: "capture-router",
    risk: "observe",
    defaultVisible: true,
    inputSchema: objectSchema({
      windowHandleHash: { type: "string" },
      targetId: { type: "string" },
      includePixels: { type: "boolean", default: false },
      reason: { type: "string" }
    })
  },
  {
    name: "window.list",
    title: "List Windows",
    description: "List top-level windows through the native host with a bounded PowerShell fallback.",
    capability: "window.read",
    provider: "host",
    risk: "read",
    defaultVisible: true,
    inputSchema: objectSchema({
      limit: { type: "number", minimum: 1, maximum: 200, default: 50 },
      includeUntitled: { type: "boolean", default: false }
    })
  },
  {
    name: "window.active",
    title: "Active Window",
    description: "Return foreground window metadata and permission boundary evidence.",
    capability: "window.read",
    provider: "host",
    risk: "read",
    defaultVisible: true,
    inputSchema: objectSchema()
  },
  {
    name: "clipboard.get",
    title: "Read Clipboard",
    description: "Read clipboard text with length/type metadata. Clipboard text is returned to the caller but not logged.",
    capability: "clipboard.read",
    provider: "host",
    risk: "read",
    defaultVisible: true,
    inputSchema: objectSchema({
      includeText: { type: "boolean", default: true },
      maxChars: { type: "number", minimum: 0, maximum: 200000, default: 200000 }
    })
  },
  {
    name: "clipboard.set",
    title: "Write Clipboard",
    description: "Write clipboard text when clipboard write capability is explicitly enabled.",
    capability: "clipboard.write",
    provider: "powershell-probe",
    risk: "optional",
    defaultVisible: false,
    enableEnv: "WINDOWS_CONTROL_MCP_ENABLE_CLIPBOARD_WRITE",
    inputSchema: objectSchema({ text: { type: "string" } }, ["text"])
  },
  {
    name: "window.focus",
    title: "Focus Window",
    description: "Intrusive foreground fallback; hidden by default.",
    capability: "window.foreground",
    provider: "host",
    risk: "intrusive",
    defaultVisible: false,
    enableEnv: "WINDOWS_CONTROL_MCP_ENABLE_WINDOW_FOREGROUND",
    inputSchema: objectSchema({
      windowHandleHash: { type: "string" },
      acknowledgeIntrusive: { type: "boolean" },
      expectedImpact: expectedImpactSchema,
      reason: { type: "string" }
    }, ["windowHandleHash"])
  },
  {
    name: "window.restore",
    title: "Restore Window",
    description: "Intrusive minimized-window restore fallback; hidden by default.",
    capability: "window.restore",
    provider: "host",
    risk: "intrusive",
    defaultVisible: false,
    enableEnv: "WINDOWS_CONTROL_MCP_ENABLE_WINDOW_RESTORE",
    inputSchema: objectSchema({
      windowHandleHash: { type: "string" },
      acknowledgeIntrusive: { type: "boolean" },
      expectedImpact: expectedImpactSchema,
      reason: { type: "string" }
    }, ["windowHandleHash"])
  },
  {
    name: "input.type",
    title: "Type Text",
    description: "Intrusive keyboard fallback; hidden by default.",
    capability: "input.keyboard",
    provider: "host",
    risk: "intrusive",
    defaultVisible: false,
    enableEnv: "WINDOWS_CONTROL_MCP_ENABLE_INTRUSIVE_KEYBOARD",
    inputSchema: objectSchema({
      text: { type: "string" },
      acknowledgeIntrusive: { type: "boolean" },
      expectedImpact: expectedImpactSchema,
      reason: { type: "string" }
    }, ["text"])
  },
  {
    name: "input.key",
    title: "Press Key",
    description: "Intrusive keyboard fallback; hidden by default.",
    capability: "input.keyboard",
    provider: "host",
    risk: "intrusive",
    defaultVisible: false,
    enableEnv: "WINDOWS_CONTROL_MCP_ENABLE_INTRUSIVE_KEYBOARD",
    inputSchema: objectSchema({
      key: { type: "string" },
      acknowledgeIntrusive: { type: "boolean" },
      expectedImpact: expectedImpactSchema,
      reason: { type: "string" }
    }, ["key"])
  },
  {
    name: "pointer.move",
    title: "Move Pointer",
    description: "Intrusive pointer fallback; hidden by default.",
    capability: "input.pointer",
    provider: "host",
    risk: "intrusive",
    defaultVisible: false,
    enableEnv: "WINDOWS_CONTROL_MCP_ENABLE_INTRUSIVE_POINTER",
    inputSchema: objectSchema({
      x: { type: "number" },
      y: { type: "number" },
      acknowledgeIntrusive: { type: "boolean" },
      expectedImpact: expectedImpactSchema,
      reason: { type: "string" }
    }, ["x", "y"])
  },
  {
    name: "pointer.click",
    title: "Pointer Click",
    description: "Intrusive pointer fallback; hidden by default.",
    capability: "input.pointer",
    provider: "host",
    risk: "intrusive",
    defaultVisible: false,
    enableEnv: "WINDOWS_CONTROL_MCP_ENABLE_INTRUSIVE_POINTER",
    inputSchema: objectSchema({
      x: { type: "number" },
      y: { type: "number" },
      acknowledgeIntrusive: { type: "boolean" },
      expectedImpact: expectedImpactSchema,
      reason: { type: "string" }
    }, ["x", "y"])
  },
  {
    name: "exec.run",
    title: "Run Command",
    description: "Argv-only local execution plane; hidden by default.",
    capability: "exec.run",
    provider: "exec",
    risk: "exec",
    defaultVisible: false,
    enableEnv: "WINDOWS_CONTROL_MCP_ENABLE_EXEC",
    inputSchema: objectSchema({
      argv: { type: "array", items: { type: "string" }, minItems: 1 },
      cwd: { type: "string" },
      timeoutMs: { type: "number", minimum: 100, maximum: 60000, default: 5000 },
      acknowledgeIntrusive: { type: "boolean" },
      reason: { type: "string" }
    }, ["argv"])
  },
  {
    name: "admin.request",
    title: "Admin Request",
    description: "Create a pending admin request without elevating the agent.",
    capability: "admin.request",
    provider: "admin-broker",
    risk: "admin",
    defaultVisible: false,
    enableEnv: "WINDOWS_CONTROL_MCP_ENABLE_ADMIN_REQUEST",
    inputSchema: objectSchema({
      action: { type: "string" },
      reason: { type: "string" },
      acknowledgeIntrusive: { type: "boolean" }
    }, ["action"])
  },
  {
    name: "maa.run",
    title: "Run Maa Pipeline",
    description: "Run a gated Maa pipeline after dry-run scan; hidden by default.",
    capability: "maa.pipeline",
    provider: "maa",
    risk: "workflow",
    defaultVisible: false,
    enableEnv: "WINDOWS_CONTROL_MCP_ENABLE_MAA_PIPELINE",
    inputSchema: objectSchema({
      pipeline: { type: "object", additionalProperties: true },
      windowHandleHash: { type: "string" },
      dryRun: { type: "boolean", default: true },
      execute: { type: "boolean", default: false },
      acknowledgeIntrusive: { type: "boolean" },
      expectedImpact: expectedImpactSchema,
      reason: { type: "string" }
    }, ["pipeline"])
  },
  {
    name: "workflow.run",
    title: "Run Workflow",
    description: "Run a gated serial workflow of allowlisted Windows Control MCP tools.",
    capability: "workflow.run",
    provider: "workflow",
    risk: "workflow",
    defaultVisible: false,
    enableEnv: "WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW",
    inputSchema: objectSchema({
      steps: { type: "array", maxItems: 20, items: { type: "object", additionalProperties: true } },
      acknowledgeIntrusive: { type: "boolean" },
      reason: { type: "string" }
    }, ["steps"])
  },
  {
    name: "dom.find",
    title: "Find DOM Node",
    description: "Optional CDP DOM resolver; hidden unless DOM provider is enabled.",
    capability: "dom.provider",
    provider: "dom",
    risk: "optional",
    defaultVisible: false,
    enableEnv: "WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER",
    inputSchema: objectSchema({
      selector: { type: "string" },
      text: { type: "string" },
      role: { type: "string" }
    })
  },
  {
    name: "action.setValue",
    title: "Set Value",
    description: "Optional semantic set-value action; hidden by default.",
    capability: "action.semantic.optional",
    provider: "action-router",
    risk: "optional",
    defaultVisible: false,
    enableEnv: "WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS",
    inputSchema: objectSchema({
      targetId: { type: "string" },
      value: { type: "string" }
    }, ["targetId", "value"])
  },
  {
    name: "action.select",
    title: "Select",
    description: "Optional semantic select action; hidden by default.",
    capability: "action.semantic.optional",
    provider: "action-router",
    risk: "optional",
    defaultVisible: false,
    enableEnv: "WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS",
    inputSchema: objectSchema({
      targetId: { type: "string" },
      value: { type: "string" }
    }, ["targetId", "value"])
  }
];

export const TOOL_BY_NAME = new Map(TOOL_CATALOG.map((tool) => [tool.name, tool]));

export function isEnvEnabled(env: RuntimeEnv, name: string | undefined): boolean {
  return Boolean(name && env[name] === "1");
}

export function isTrustedFullAuto(env: RuntimeEnv = process.env): boolean {
  return env.WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO === "1"
    || env.WINDOWS_CONTROL_MCP_PROFILE === "full-auto";
}

export function isToolEnabled(tool: ToolDefinition, env: RuntimeEnv = process.env): boolean {
  return tool.defaultVisible || isTrustedFullAuto(env) || isEnvEnabled(env, tool.enableEnv);
}

export function listVisibleToolDefinitions(env: RuntimeEnv = process.env): ToolDefinition[] {
  return TOOL_CATALOG.filter((tool) => isToolEnabled(tool, env));
}

export function listDefaultToolDefinitions(): ToolDefinition[] {
  return DEFAULT_TOOL_NAMES.map((name) => {
    const tool = TOOL_BY_NAME.get(name);
    if (!tool) {
      throw new Error(`Missing default tool definition: ${name}`);
    }
    return tool;
  });
}

export function listCapabilityStates(env: RuntimeEnv = process.env): CapabilityState[] {
  const trustedFullAuto = isTrustedFullAuto(env);
  const byCapability = new Map<string, CapabilityState>();
  for (const tool of TOOL_CATALOG) {
    const enabled = isToolEnabled(tool, env);
    const existing = byCapability.get(tool.capability);
    if (existing) {
      existing.enabled = existing.enabled || enabled;
      existing.defaultVisible = existing.defaultVisible || tool.defaultVisible || trustedFullAuto;
      existing.tools.push(tool.name);
      continue;
    }

    byCapability.set(tool.capability, {
      capability: tool.capability,
      enabled,
      defaultVisible: tool.defaultVisible || trustedFullAuto,
      enableEnv: tool.enableEnv,
      tools: [tool.name],
      risk: tool.risk
    });
  }

  return [...byCapability.values()].sort((a, b) => a.capability.localeCompare(b.capability));
}
