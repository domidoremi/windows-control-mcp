#!/usr/bin/env node
import { Server } from "@modelcontextprotocol/sdk/server/index.js";
import { StdioServerTransport } from "@modelcontextprotocol/sdk/server/stdio.js";
import { CallToolRequestSchema, ListToolsRequestSchema, type CallToolResult, type Tool } from "@modelcontextprotocol/sdk/types.js";
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

import { applyEvidenceLevel, failure, normalizeEvidenceLevel, nowMs, TOOL_ERROR_CODES, WindowsControlRuntime, withMcpResponseControlProperties, type RuntimeEnv, type ToolDefinition, type ToolResult, type ToolRisk } from "@windows-control-mcp/core";

type SchemaNode = Record<string, unknown>;

type SchemaValidationIssue = {
  path: string;
  reason: string;
  expected?: unknown;
  actual?: string;
};

function isReadOnlyRisk(risk: ToolRisk): boolean {
  return risk === "read" || risk === "observe";
}

const toolResultOutputSchema: Tool["outputSchema"] = {
  type: "object",
  properties: {
    ok: { type: "boolean" },
    capability: { type: "string" },
    provider: { type: "string" },
    durationMs: { type: "number" },
    traceId: { type: "string" },
    stalenessMs: { type: ["number", "null"] },
    warnings: { type: "array", items: { type: "string" } },
    warningCount: { type: "number" },
    outputBudget: {
      type: "object",
      properties: {
        evidenceLevel: { type: "string", enum: ["summary", "standard", "debug"] },
        payloadBytes: { type: "number" },
        estimatedTokens: { type: "number" },
        estimateMethod: { type: "string", const: "utf8-json-bytes-div-4" },
        dataIncluded: { type: "boolean" },
        summaryBytes: { type: "number" },
        evidenceBytes: { type: "number" },
        dataBytes: { type: "number" },
        errorBytes: { type: "number" },
        warningBytes: { type: "number" },
        warningCount: { type: "number" },
        requestedMaxTokens: { type: "number" },
        status: { type: "string", enum: ["within-budget", "over-budget", "not-requested"] },
        recommendedEvidenceLevel: { type: "string", enum: ["summary", "standard", "debug"] },
        canReduceEvidenceLevel: { type: "boolean" },
        minimumEvidenceLevelReached: { type: "boolean" }
      },
      required: [
        "evidenceLevel",
        "payloadBytes",
        "estimatedTokens",
        "estimateMethod",
        "dataIncluded",
        "summaryBytes",
        "evidenceBytes",
        "dataBytes",
        "errorBytes",
        "warningBytes",
        "warningCount",
        "status",
        "recommendedEvidenceLevel",
        "canReduceEvidenceLevel",
        "minimumEvidenceLevelReached"
      ],
      additionalProperties: true
    },
    evidence: { type: "object", additionalProperties: true },
    evidenceLevel: { type: "string", enum: ["summary", "standard", "debug"] },
    summary: { type: "object", additionalProperties: true },
    data: { type: "object", additionalProperties: true },
    error: {
      type: "object",
      properties: {
        code: { type: "string", enum: [...TOOL_ERROR_CODES] },
        message: { type: "string" },
        messageLength: { type: "number" },
        messagePreview: { type: "string" },
        capability: { type: "string" },
        capabilityLength: { type: "number" },
        capabilityPreview: { type: "string" },
        provider: { type: "string" },
        providerLength: { type: "number" },
        providerPreview: { type: "string" },
        recoverable: { type: "boolean" },
        nextAction: { type: "string" },
        nextActionLength: { type: "number" },
        nextActionPreview: { type: "string" }
      },
      required: ["code", "recoverable"],
      additionalProperties: true
    }
  },
  required: [
    "ok",
    "capability",
    "provider",
    "durationMs",
    "traceId",
    "stalenessMs",
    "warnings",
    "outputBudget",
    "evidence",
    "evidenceLevel"
  ]
};

const mcpAdapterTool = {
  capability: "mcp.adapter",
  provider: "mcp"
} satisfies Pick<ToolDefinition, "capability" | "provider">;

function readPackageVersion(): string {
  const packageJson = JSON.parse(readFileSync(new URL("../../package.json", import.meta.url), "utf8")) as { version?: unknown };
  if (typeof packageJson.version !== "string" || packageJson.version.length === 0) {
    throw new Error("packages/mcp/package.json must define a string version.");
  }
  return packageJson.version;
}

export const WINDOWS_CONTROL_MCP_SERVER_INFO = {
  name: "windows-control-mcp",
  version: readPackageVersion()
} as const;

export const WINDOWS_CONTROL_MCP_SERVER_CAPABILITIES = {
  tools: {
    listChanged: false
  }
} as const;

function isObjectValue(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

function schemaTypes(schema: SchemaNode): string[] {
  const type = schema.type;
  if (typeof type === "string") {
    return [type];
  }
  return Array.isArray(type) ? type.filter((item): item is string => typeof item === "string") : [];
}

function valueType(value: unknown): string {
  if (value === null) {
    return "null";
  }
  if (Array.isArray(value)) {
    return "array";
  }
  if (typeof value === "number") {
    return Number.isFinite(value) ? "number" : "non-finite-number";
  }
  return typeof value;
}

function valueMatchesSchemaType(value: unknown, type: string): boolean {
  if (type === "object") {
    return isObjectValue(value);
  }
  if (type === "array") {
    return Array.isArray(value);
  }
  if (type === "number") {
    return typeof value === "number" && Number.isFinite(value);
  }
  if (type === "null") {
    return value === null;
  }
  return typeof value === type;
}

function validateAgainstSchema(value: unknown, schema: SchemaNode, path = "$"): SchemaValidationIssue | null {
  const types = schemaTypes(schema);
  if (types.length > 0 && !types.some((type) => valueMatchesSchemaType(value, type))) {
    return {
      path,
      reason: "type",
      expected: types.length === 1 ? types[0] : types,
      actual: valueType(value)
    };
  }

  if (Array.isArray(schema.enum) && !schema.enum.some((item) => Object.is(item, value))) {
    return { path, reason: "enum", expected: schema.enum, actual: valueType(value) };
  }

  if ("const" in schema && !Object.is(schema.const, value)) {
    return { path, reason: "const", expected: schema.const, actual: valueType(value) };
  }

  if (typeof value === "number" && Number.isFinite(value)) {
    if (typeof schema.minimum === "number" && value < schema.minimum) {
      return { path, reason: "minimum", expected: schema.minimum, actual: String(value) };
    }
    if (typeof schema.maximum === "number" && value > schema.maximum) {
      return { path, reason: "maximum", expected: schema.maximum, actual: String(value) };
    }
  }

  if (Array.isArray(value)) {
    if (typeof schema.minItems === "number" && value.length < schema.minItems) {
      return { path, reason: "minItems", expected: schema.minItems, actual: String(value.length) };
    }
    if (typeof schema.maxItems === "number" && value.length > schema.maxItems) {
      return { path, reason: "maxItems", expected: schema.maxItems, actual: String(value.length) };
    }
    if (isObjectValue(schema.items)) {
      for (const [index, item] of value.entries()) {
        const issue = validateAgainstSchema(item, schema.items, `${path}[${index}]`);
        if (issue) {
          return issue;
        }
      }
    }
  }

  if (isObjectValue(value)) {
    const properties = isObjectValue(schema.properties) ? schema.properties : {};
    const required = Array.isArray(schema.required) ? schema.required.filter((item): item is string => typeof item === "string") : [];
    for (const key of required) {
      if (!(key in value)) {
        return { path: `${path}.${key}`, reason: "required", expected: "present", actual: "missing" };
      }
    }
    if (schema.additionalProperties === false) {
      for (const key of Object.keys(value)) {
        if (!(key in properties)) {
          return { path: `${path}.${key}`, reason: "additionalProperties", expected: "not allowed", actual: "present" };
        }
      }
    }
    for (const [key, propertySchema] of Object.entries(properties)) {
      if (key in value && isObjectValue(propertySchema)) {
        const issue = validateAgainstSchema(value[key], propertySchema, `${path}.${key}`);
        if (issue) {
          return issue;
        }
      }
    }
  }

  return null;
}

function validateMcpToolArguments(tool: ToolDefinition, args: unknown): SchemaValidationIssue | null {
  return validateAgainstSchema(args, withMcpResponseControlProperties(tool.inputSchema), "$");
}

function toMcpTool(tool: ToolDefinition): Tool {
  const readOnly = isReadOnlyRisk(tool.risk);
  return {
    name: tool.name,
    title: tool.title,
    description: tool.description,
    inputSchema: withMcpResponseControlProperties(tool.inputSchema) as Tool["inputSchema"],
    outputSchema: toolResultOutputSchema,
    _meta: {
      "windows-control-mcp/capability": tool.capability,
      "windows-control-mcp/provider": tool.provider,
      "windows-control-mcp/risk": tool.risk,
      "windows-control-mcp/defaultVisible": tool.defaultVisible,
      ...(tool.enableEnv ? { "windows-control-mcp/enableEnv": tool.enableEnv } : {})
    },
    annotations: {
      readOnlyHint: readOnly,
      destructiveHint: !readOnly,
      idempotentHint: readOnly,
      openWorldHint: tool.provider !== "core"
    }
  };
}

function toCallToolResult(result: ToolResult): CallToolResult {
  return {
    isError: !result.ok,
    structuredContent: result as Record<string, unknown>,
    content: [
      {
        type: "text",
        text: JSON.stringify(result, null, 2)
      }
    ]
  };
}

function attachRuntimeDisposal(server: Server, runtime: WindowsControlRuntime): void {
  const close = server.close.bind(server);
  let disposePromise: Promise<void> | undefined;
  const disposeRuntime = () => {
    disposePromise ??= Promise.resolve().then(() => runtime.dispose());
    return disposePromise;
  };
  const reportDisposeError = (error: unknown) => {
    server.onerror?.(error instanceof Error ? error : new Error(String(error)));
  };

  server.close = async () => {
    try {
      await close();
    } finally {
      await disposeRuntime();
    }
  };

  const onclose = server.onclose;
  server.onclose = () => {
    onclose?.();
    void disposeRuntime().catch(reportDisposeError);
  };
}

export function createServer(env: RuntimeEnv = process.env, runtime = new WindowsControlRuntime(env)): Server {
  const server = new Server(
    WINDOWS_CONTROL_MCP_SERVER_INFO,
    {
      capabilities: WINDOWS_CONTROL_MCP_SERVER_CAPABILITIES
    }
  );

  server.setRequestHandler(ListToolsRequestSchema, async () => ({
    tools: runtime.listTools().map(toMcpTool)
  }));

  server.setRequestHandler(CallToolRequestSchema, async (request) => {
    const startedAt = nowMs();
    const args = request.params.arguments ?? {};
    const evidenceLevel = normalizeEvidenceLevel(args && typeof args === "object" ? (args as Record<string, unknown>).evidenceLevel : undefined);
    const maxOutputTokens = args && typeof args === "object" ? (args as Record<string, unknown>).maxOutputTokens : undefined;
    try {
      const visibleTool = runtime.listTools().find((tool) => tool.name === request.params.name);
      if (visibleTool) {
        const validationIssue = validateMcpToolArguments(visibleTool, args);
        if (validationIssue) {
          const result = applyEvidenceLevel(failure(
            visibleTool,
            startedAt,
            "validation_failed",
            "MCP tool arguments do not match the published input schema.",
            "Fix the reported input path and retry the tool call.",
            {
              evidence: {
                requestedTool: request.params.name,
                inputPath: validationIssue.path,
                validationReason: validationIssue.reason,
                expected: validationIssue.expected ?? null,
                actual: validationIssue.actual ?? null
              }
            }
          ), evidenceLevel, maxOutputTokens as number | undefined);
          return toCallToolResult(result);
        }
      }
      const result = applyEvidenceLevel(await runtime.runTool(request.params.name, args), evidenceLevel, maxOutputTokens as number | undefined);
      return toCallToolResult(result);
    } catch (error) {
      server.onerror?.(error instanceof Error ? error : new Error(String(error)));
      const result = applyEvidenceLevel(failure(
        mcpAdapterTool,
        startedAt,
        "internal_error",
        "MCP adapter failed while running the requested tool.",
        "Inspect the MCP server error log, fix the runtime failure, and retry the tool call.",
        {
          recoverable: true,
          evidence: {
            requestedTool: request.params.name,
            errorName: error instanceof Error ? error.name : typeof error,
            errorMessage: error instanceof Error ? error.message : String(error)
          }
        }
      ), evidenceLevel, maxOutputTokens as number | undefined);
      return toCallToolResult(result);
    }
  });

  attachRuntimeDisposal(server, runtime);

  return server;
}

export async function main(): Promise<void> {
  const server = createServer(process.env);
  const transport = new StdioServerTransport();
  const shutdown = () => {
    void server.close().finally(() => {
      process.exit(0);
    });
  };
  process.once("SIGINT", shutdown);
  process.once("SIGTERM", shutdown);
  await server.connect(transport);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error) => {
    console.error(error);
    process.exit(1);
  });
}
