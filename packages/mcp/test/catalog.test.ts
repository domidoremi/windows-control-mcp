import assert from "node:assert/strict";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { join } from "node:path";
import { tmpdir } from "node:os";
import test from "node:test";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { InMemoryTransport } from "@modelcontextprotocol/sdk/inMemory.js";

import { applyEvidenceLevel, DEFAULT_TOOL_NAMES, HIDDEN_TOOL_NAMES, listMcpToolDefinitions, TOOL_ERROR_CODES, WindowsControlRuntime } from "@windows-control-mcp/core";
import { createServer, WINDOWS_CONTROL_MCP_SERVER_CAPABILITIES, WINDOWS_CONTROL_MCP_SERVER_INFO } from "../src/server.js";

type HealthCallPayload = {
  data?: { agentAutoStart?: boolean };
  evidenceLevel?: string;
  outputBudget?: {
    requestedMaxTokens?: number;
    status?: string;
    recommendedEvidenceLevel?: string;
    canReduceEvidenceLevel?: boolean;
    minimumEvidenceLevelReached?: boolean;
  };
};

const toolResultRequiredFields = [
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
] as const;

const toolResultOptionalFields = [
  "warningCount",
  "summary",
  "data",
  "error"
] as const;

const outputBudgetFields = [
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
  "requestedMaxTokens",
  "status",
  "recommendedEvidenceLevel",
  "canReduceEvidenceLevel",
  "minimumEvidenceLevelReached"
] as const;

test("mcp runtime exposes only the default catalog by default", () => {
  const runtime = new WindowsControlRuntime({});
  assert.deepEqual(runtime.listTools().map((tool) => tool.name), [...DEFAULT_TOOL_NAMES]);
});

test("mcp server identity and capabilities stay explicit", async () => {
  const packageJson = JSON.parse(await readFile(new URL("../../package.json", import.meta.url), "utf8")) as { version?: string };
  assert.equal(WINDOWS_CONTROL_MCP_SERVER_INFO.name, "windows-control-mcp");
  assert.equal(WINDOWS_CONTROL_MCP_SERVER_INFO.version, packageJson.version);
  assert.deepEqual(WINDOWS_CONTROL_MCP_SERVER_CAPABILITIES, {
    tools: {
      listChanged: false
    }
  });
});

test("mcp call path returns json tool result", async () => {
  const runtime = new WindowsControlRuntime({});
  const result = await runtime.runTool("health", {});
  assert.equal(result.ok, true);
  assert.equal(result.capability, "core.health");
  assert.equal(result.data?.agentAutoStart, false);
});

test("mcp tool schemas expose evidenceLevel without changing default runtime catalog", () => {
  const mcpTools = listMcpToolDefinitions({});
  assert.deepEqual(mcpTools.map((tool) => tool.name), [...DEFAULT_TOOL_NAMES]);
  assert.equal(mcpTools.some((tool) => tool.name === "automation.step"), true);
  for (const tool of mcpTools) {
    assert.equal(tool.inputSchema.properties?.evidenceLevel && typeof tool.inputSchema.properties.evidenceLevel === "object", true);
    assert.equal(tool.inputSchema.properties?.maxOutputTokens && typeof tool.inputSchema.properties.maxOutputTokens === "object", true);
  }
});

test("mcp optional semantic action schemas expose host timeout controls", () => {
  const tools = new Map(listMcpToolDefinitions({ WINDOWS_CONTROL_MCP_PROFILE: "desktop-auto" }).map((tool) => [tool.name, tool]));
  for (const name of ["action.setValue", "action.select"]) {
    const tool = tools.get(name);
    assert.equal(Boolean(tool), true);
    const timeout = tool?.inputSchema.properties?.timeoutMs as { type?: string; minimum?: number; maximum?: number; default?: number };
    assert.equal(timeout.type, "number");
    assert.equal(timeout.minimum, 50);
    assert.equal(timeout.maximum, 5000);
    assert.equal(timeout.default, 800);
  }
});

test("mcp tool schemas keep audit query explicit env-only across profiles", () => {
  const profileEnvs = [
    { WINDOWS_CONTROL_MCP_PROFILE: "desktop-auto" },
    { WINDOWS_CONTROL_MCP_PROFILE: "input-auto" },
    { WINDOWS_CONTROL_MCP_PROFILE: "system-auto" },
    { WINDOWS_CONTROL_MCP_PROFILE: "dev-auto" },
    { WINDOWS_CONTROL_MCP_PROFILE: "full-auto" },
    { WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO: "1" }
  ];

  for (const env of profileEnvs) {
    const toolNames = new Set(listMcpToolDefinitions(env).map((tool) => tool.name));
    assert.equal(toolNames.has("audit.query"), false, `audit.query must stay env-only for ${JSON.stringify(env)}`);
  }

  const devAutoToolNames = new Set(listMcpToolDefinitions({ WINDOWS_CONTROL_MCP_PROFILE: "dev-auto" }).map((tool) => tool.name));
  assert.equal(devAutoToolNames.has("workflow.run"), true);
  assert.equal(devAutoToolNames.has("maa.run"), true);

  const envOnlyToolNames = new Set(listMcpToolDefinitions({ WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY: "1" }).map((tool) => tool.name));
  assert.equal(envOnlyToolNames.has("audit.query"), true);
});

test("mcp summary evidence level omits bulky data while debug preserves it", async () => {
  const runtime = new WindowsControlRuntime({});
  const result = await runtime.runTool("health", {});
  const summary = applyEvidenceLevel(result, "summary");
  assert.equal(summary.evidenceLevel, "summary");
  assert.equal(summary.data, undefined);
  assert.equal(summary.summary?.agentAutoStart, undefined);
  assert.equal(summary.summary?.name, "windows-control-mcp");
  assert.equal(summary.outputBudget?.evidenceLevel, "summary");
  assert.equal(summary.outputBudget?.dataIncluded, false);
  assert.equal(summary.outputBudget?.estimateMethod, "utf8-json-bytes-div-4");
  assert.equal(typeof summary.outputBudget?.estimatedTokens, "number");

  const debug = applyEvidenceLevel(result, "debug");
  assert.equal(debug.evidenceLevel, "debug");
  assert.equal(debug.data?.agentAutoStart, false);
  assert.equal(debug.outputBudget?.evidenceLevel, "debug");
  assert.equal(debug.outputBudget?.dataIncluded, true);
  assert.equal((debug.outputBudget?.estimatedTokens ?? 0) > (summary.outputBudget?.estimatedTokens ?? 0), true);
});

test("mcp output budget hint reports over-budget evidence without truncating", async () => {
  const runtime = new WindowsControlRuntime({});
  const result = await runtime.runTool("health", {});
  const debug = applyEvidenceLevel(result, "debug", 1);
  assert.equal(debug.evidenceLevel, "debug");
  assert.equal(debug.data?.agentAutoStart, false);
  assert.equal(debug.outputBudget?.requestedMaxTokens, 1);
  assert.equal(debug.outputBudget?.status, "over-budget");
  assert.equal(debug.outputBudget?.recommendedEvidenceLevel, "standard");
  assert.equal(debug.outputBudget?.canReduceEvidenceLevel, true);
  assert.equal(debug.outputBudget?.minimumEvidenceLevelReached, false);

  const summary = applyEvidenceLevel(result, "summary", 1);
  assert.equal(summary.data, undefined);
  assert.equal(summary.outputBudget?.requestedMaxTokens, 1);
  assert.equal(summary.outputBudget?.status, "over-budget");
  assert.equal(summary.outputBudget?.recommendedEvidenceLevel, "summary");
  assert.equal(summary.outputBudget?.canReduceEvidenceLevel, false);
  assert.equal(summary.outputBudget?.minimumEvidenceLevelReached, true);
});

test("mcp server applies maxOutputTokens from tool arguments", async () => {
  const server = createServer({});
  const client = new Client({ name: "unit-mcp-client", version: "0.1.0" });
  const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
  try {
    await Promise.all([
      server.connect(serverTransport),
      client.connect(clientTransport)
    ]);
    const tools = await client.listTools();
    assert.deepEqual(tools.tools.map((tool) => tool.name), [...DEFAULT_TOOL_NAMES]);
    for (const tool of tools.tools) {
      assert.equal(tool.inputSchema.properties?.maxOutputTokens && typeof tool.inputSchema.properties.maxOutputTokens === "object", true);
      const outputSchema = tool.outputSchema as { type?: string; properties?: Record<string, unknown>; required?: string[] } | undefined;
      assert.equal(outputSchema?.type, "object");
      const outputBudgetSchema = outputSchema?.properties?.outputBudget as { properties?: Record<string, unknown>; required?: string[] } | undefined;
      const errorSchema = outputSchema?.properties?.error as { properties?: Record<string, { enum?: string[] } | unknown>; required?: string[] } | undefined;
      for (const field of toolResultRequiredFields) {
        assert.equal(outputSchema?.required?.includes(field), true, `tool result schema should require ${field}`);
        assert.equal(outputSchema?.properties?.[field] && typeof outputSchema.properties[field] === "object", true, `tool result schema should define ${field}`);
      }
      for (const field of toolResultOptionalFields) {
        assert.equal(outputSchema?.required?.includes(field), false, `tool result schema should not require ${field}`);
        assert.equal(outputSchema?.properties?.[field] && typeof outputSchema.properties[field] === "object", true, `tool result schema should define ${field}`);
      }
      assert.equal(outputBudgetSchema && typeof outputBudgetSchema === "object", true);
      for (const field of outputBudgetFields) {
        assert.equal(outputBudgetSchema?.properties?.[field] && typeof outputBudgetSchema.properties[field] === "object", true, `outputBudget schema should define ${field}`);
        if (field !== "requestedMaxTokens") {
          assert.equal(outputBudgetSchema?.required?.includes(field), true, `outputBudget schema should require ${field}`);
        }
      }
      assert.equal(errorSchema && typeof errorSchema === "object", true);
      for (const field of ["code", "recoverable"]) {
        assert.equal(errorSchema?.required?.includes(field), true, `error schema should require ${field}`);
      }
      for (const field of [
        "code",
        "message",
        "messageLength",
        "messagePreview",
        "capability",
        "capabilityLength",
        "capabilityPreview",
        "provider",
        "providerLength",
        "providerPreview",
        "recoverable",
        "nextAction",
        "nextActionLength",
        "nextActionPreview"
      ]) {
        assert.equal(errorSchema?.properties?.[field] && typeof errorSchema.properties[field] === "object", true, `error schema should define ${field}`);
      }
      assert.deepEqual((errorSchema?.properties?.code as { enum?: string[] } | undefined)?.enum, [...TOOL_ERROR_CODES]);
    }

    const result = await client.callTool({
      name: "health",
      arguments: { evidenceLevel: "debug", maxOutputTokens: 1 }
    });
    assert.equal(result.isError, false);
    const content = Array.isArray(result.content) ? result.content : [];
    const firstContent = content[0] as { type?: string; text?: string } | undefined;
    assert.equal(firstContent?.type, "text");
    const payload = JSON.parse(typeof firstContent?.text === "string" ? firstContent.text : "{}") as HealthCallPayload;
    const structuredPayload = result.structuredContent as HealthCallPayload | undefined;
    assert.deepEqual(structuredPayload, payload);
    assert.equal(payload.data?.agentAutoStart, false);
    assert.equal(payload.outputBudget?.requestedMaxTokens, 1);
    assert.equal(payload.outputBudget?.status, "over-budget");
    assert.equal(payload.outputBudget?.recommendedEvidenceLevel, "standard");
    assert.equal(payload.outputBudget?.canReduceEvidenceLevel, true);
    assert.equal(payload.outputBudget?.minimumEvidenceLevelReached, false);
    assert.equal(structuredPayload?.data?.agentAutoStart, false);
    assert.equal(structuredPayload?.evidenceLevel, "debug");
    assert.equal(structuredPayload?.outputBudget?.requestedMaxTokens, 1);
    assert.equal(structuredPayload?.outputBudget?.status, "over-budget");
  } finally {
    await client.close();
    await server.close();
  }
});

test("mcp server annotations reflect tool risk for visible profile tools", async () => {
  const server = createServer({ WINDOWS_CONTROL_MCP_PROFILE: "dev-auto" });
  const client = new Client({ name: "unit-mcp-client", version: "0.1.0" });
  const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
  try {
    await Promise.all([
      server.connect(serverTransport),
      client.connect(clientTransport)
    ]);

    const tools = await client.listTools();
    const byName = new Map(tools.tools.map((tool) => [tool.name, tool]));
    const expectedTools = listMcpToolDefinitions({ WINDOWS_CONTROL_MCP_PROFILE: "dev-auto" });
    assert.equal(byName.size, expectedTools.length);
    for (const expectedTool of expectedTools) {
      const actualTool = byName.get(expectedTool.name);
      const readOnly = expectedTool.risk === "read" || expectedTool.risk === "observe";
      assert.equal(Boolean(actualTool), true, `${expectedTool.name} should be listed`);
      assert.equal(actualTool?.annotations?.readOnlyHint, readOnly, `${expectedTool.name} readOnlyHint`);
      assert.equal(actualTool?.annotations?.destructiveHint, !readOnly, `${expectedTool.name} destructiveHint`);
      assert.equal(actualTool?.annotations?.idempotentHint, readOnly, `${expectedTool.name} idempotentHint`);
      assert.equal(actualTool?.annotations?.openWorldHint, expectedTool.provider !== "core", `${expectedTool.name} openWorldHint`);
      assert.equal(actualTool?._meta?.["windows-control-mcp/risk"], expectedTool.risk, `${expectedTool.name} risk metadata`);
      assert.equal(actualTool?._meta?.["windows-control-mcp/capability"], expectedTool.capability, `${expectedTool.name} capability metadata`);
      assert.equal(actualTool?._meta?.["windows-control-mcp/provider"], expectedTool.provider, `${expectedTool.name} provider metadata`);
      assert.equal(actualTool?._meta?.["windows-control-mcp/defaultVisible"], expectedTool.defaultVisible, `${expectedTool.name} defaultVisible metadata`);
      if (expectedTool.enableEnv) {
        assert.equal(actualTool?._meta?.["windows-control-mcp/enableEnv"], expectedTool.enableEnv, `${expectedTool.name} enableEnv metadata`);
      } else {
        assert.equal("windows-control-mcp/enableEnv" in (actualTool?._meta ?? {}), false, `${expectedTool.name} enableEnv metadata`);
      }
    }
    assert.equal(byName.get("health")?.annotations?.readOnlyHint, true);
    assert.equal(byName.get("health")?.annotations?.destructiveHint, false);
    assert.equal(byName.get("health")?.annotations?.idempotentHint, true);
    assert.equal(byName.get("health")?._meta?.["windows-control-mcp/risk"], "read");
    assert.equal(byName.get("health")?._meta?.["windows-control-mcp/capability"], "core.health");
    assert.equal(byName.get("pointer.click")?.annotations?.readOnlyHint, false);
    assert.equal(byName.get("pointer.click")?.annotations?.destructiveHint, true);
    assert.equal(byName.get("pointer.click")?._meta?.["windows-control-mcp/provider"], "host");
    assert.equal(byName.get("pointer.click")?._meta?.["windows-control-mcp/enableEnv"], "WINDOWS_CONTROL_MCP_ENABLE_INTRUSIVE_POINTER");
    assert.equal(byName.get("exec.run")?.annotations?.destructiveHint, true);
    assert.equal(byName.get("exec.run")?._meta?.["windows-control-mcp/risk"], "exec");
    assert.equal(byName.get("workflow.run")?.annotations?.destructiveHint, true);
    assert.equal(byName.get("clipboard.set")?.annotations?.readOnlyHint, false);
    assert.equal(byName.get("clipboard.set")?.annotations?.destructiveHint, true);
    assert.equal(byName.get("clipboard.set")?.annotations?.openWorldHint, true);
  } finally {
    await client.close();
    await server.close();
  }
});

test("mcp server tools/list uses the injected runtime catalog", async () => {
  const runtime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_PROFILE: "dev-auto" });
  const server = createServer({}, runtime);
  const client = new Client({ name: "unit-mcp-client", version: "0.1.0" });
  const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
  try {
    await Promise.all([
      server.connect(serverTransport),
      client.connect(clientTransport)
    ]);

    const tools = await client.listTools();
    const names = tools.tools.map((tool) => tool.name);
    for (const hiddenName of HIDDEN_TOOL_NAMES) {
      assert.equal(names.includes(hiddenName), true, `${hiddenName} should come from injected runtime catalog`);
    }
  } finally {
    await client.close();
    await server.close();
  }
});

test("mcp server converts unexpected runtime errors into structured tool failures", async () => {
  class ThrowingRuntime extends WindowsControlRuntime {
    override async runTool(_name: string, _rawArgs: unknown = {}): Promise<never> {
      throw new Error("unit runtime failure");
    }
  }

  const runtime = new ThrowingRuntime({});
  const server = createServer({}, runtime);
  const client = new Client({ name: "unit-mcp-client", version: "0.1.0" });
  const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
  const errors: Error[] = [];
  server.onerror = (error) => {
    errors.push(error);
  };

  try {
    await Promise.all([
      server.connect(serverTransport),
      client.connect(clientTransport)
    ]);

    const result = await client.callTool({
      name: "health",
      arguments: { evidenceLevel: "debug" }
    });
    assert.equal(result.isError, true);
    const content = Array.isArray(result.content) ? result.content : [];
    const firstContent = content[0] as { type?: string; text?: string } | undefined;
    const payload = JSON.parse(typeof firstContent?.text === "string" ? firstContent.text : "{}") as {
      error?: { code?: string; capability?: string; provider?: string };
      evidence?: { requestedTool?: string; errorMessage?: string };
    };
    assert.deepEqual(result.structuredContent, payload);
    assert.equal(payload.error?.code, "internal_error");
    assert.equal(payload.error?.capability, "mcp.adapter");
    assert.equal(payload.error?.provider, "mcp");
    assert.equal(payload.evidence?.requestedTool, "health");
    assert.equal(payload.evidence?.errorMessage, "unit runtime failure");
    assert.equal(errors[0]?.message, "unit runtime failure");
  } finally {
    await client.close();
    await server.close();
  }
});

test("mcp server returns unknown tools as structured validation failures", async () => {
  const server = createServer({});
  const client = new Client({ name: "unit-mcp-client", version: "0.1.0" });
  const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
  try {
    await Promise.all([
      server.connect(serverTransport),
      client.connect(clientTransport)
    ]);

    const result = await client.callTool({
      name: "missing.tool",
      arguments: { evidenceLevel: "debug" }
    });
    assert.equal(result.isError, true);
    const content = Array.isArray(result.content) ? result.content : [];
    const firstContent = content[0] as { type?: string; text?: string } | undefined;
    assert.equal(firstContent?.type, "text");
    const payload = JSON.parse(typeof firstContent?.text === "string" ? firstContent.text : "{}") as {
      error?: { code?: string; capability?: string; provider?: string; recoverable?: boolean; nextAction?: string };
      evidence?: { name?: string };
      evidenceLevel?: string;
      outputBudget?: { status?: string };
    };
    assert.deepEqual(result.structuredContent, payload);
    assert.equal(payload.error?.code, "validation_failed");
    assert.equal(payload.error?.capability, "unknown");
    assert.equal(payload.error?.provider, "core");
    assert.equal(payload.error?.recoverable, false);
    assert.equal(payload.error?.nextAction, "Use capabilities.list or tools/list to inspect supported tools.");
    assert.equal(payload.evidence?.name, "missing.tool");
    assert.equal(payload.evidenceLevel, "debug");
    assert.equal(payload.outputBudget?.status, "not-requested");
  } finally {
    await client.close();
    await server.close();
  }
});

test("mcp server validates visible tool arguments against input schema", async () => {
  const server = createServer({});
  const client = new Client({ name: "unit-mcp-client", version: "0.1.0" });
  const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
  try {
    await Promise.all([
      server.connect(serverTransport),
      client.connect(clientTransport)
    ]);

    const result = await client.callTool({
      name: "target.resolve",
      arguments: {
        query: { text: "Save" },
        evidenceLevel: "debug"
      }
    });
    assert.equal(result.isError, true);
    const content = Array.isArray(result.content) ? result.content : [];
    const firstContent = content[0] as { type?: string; text?: string } | undefined;
    assert.equal(firstContent?.type, "text");
    const payload = JSON.parse(typeof firstContent?.text === "string" ? firstContent.text : "{}") as {
      error?: { code?: string; capability?: string; recoverable?: boolean; nextAction?: string };
      evidence?: {
        requestedTool?: string;
        inputPath?: string;
        validationReason?: string;
        expected?: unknown;
        actual?: unknown;
      };
      evidenceLevel?: string;
    };
    assert.deepEqual(result.structuredContent, payload);
    assert.equal(payload.error?.code, "validation_failed");
    assert.equal(payload.error?.capability, "target.resolve");
    assert.equal(payload.error?.recoverable, true);
    assert.equal(payload.error?.nextAction, "Fix the reported input path and retry the tool call.");
    assert.equal(payload.evidence?.requestedTool, "target.resolve");
    assert.equal(payload.evidence?.inputPath, "$.kind");
    assert.equal(payload.evidence?.validationReason, "required");
    assert.equal(payload.evidence?.expected, "present");
    assert.equal(payload.evidence?.actual, "missing");
    assert.equal(payload.evidenceLevel, "debug");
  } finally {
    await client.close();
    await server.close();
  }
});

test("mcp server validates schema edge cases before runtime execution", async () => {
  const server = createServer({ WINDOWS_CONTROL_MCP_PROFILE: "dev-auto" });
  const client = new Client({ name: "unit-mcp-client", version: "0.1.0" });
  const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
  try {
    await Promise.all([
      server.connect(serverTransport),
      client.connect(clientTransport)
    ]);

    await assert.rejects(
      () => client.callTool({
        name: "health",
        arguments: [] as unknown as Record<string, unknown>
      }),
      /expected record/
    );

    const cases = [
      {
        tool: "health",
        args: { extra: true, evidenceLevel: "debug" },
        capability: "core.health",
        inputPath: "$.extra",
        reason: "additionalProperties",
        expected: "not allowed",
        actual: "present"
      },
      {
        tool: "action.scroll",
        args: { targetId: "target:unit", direction: "diagonal", evidenceLevel: "debug" },
        capability: "action.scroll",
        inputPath: "$.direction",
        reason: "enum",
        expected: ["up", "down", "left", "right"],
        actual: "string"
      },
      {
        tool: "window.list",
        args: { limit: 0, evidenceLevel: "debug" },
        capability: "window.read",
        inputPath: "$.limit",
        reason: "minimum",
        expected: 1,
        actual: "0"
      },
      {
        tool: "clipboard.get",
        args: { maxChars: 200001, evidenceLevel: "debug" },
        capability: "clipboard.read",
        inputPath: "$.maxChars",
        reason: "maximum",
        expected: 200000,
        actual: "200001"
      },
      {
        tool: "provider.health",
        args: { providers: [1], evidenceLevel: "debug" },
        capability: "provider.health",
        inputPath: "$.providers[0]",
        reason: "type",
        expected: "string",
        actual: "number"
      },
      {
        tool: "exec.run",
        args: { argv: [], evidenceLevel: "debug" },
        capability: "exec.run",
        inputPath: "$.argv",
        reason: "minItems",
        expected: 1,
        actual: "0"
      },
      {
        tool: "workflow.run",
        args: {
          steps: Array.from({ length: 21 }, () => ({ tool: "health", arguments: {} })),
          evidenceLevel: "debug"
        },
        capability: "workflow.run",
        inputPath: "$.steps",
        reason: "maxItems",
        expected: 20,
        actual: "21"
      }
    ] as const;

    for (const item of cases) {
      const result = await client.callTool({
        name: item.tool,
        arguments: item.args
      });
      assert.equal(result.isError, true, item.tool);
      const content = Array.isArray(result.content) ? result.content : [];
      const firstContent = content[0] as { type?: string; text?: string } | undefined;
      const payload = JSON.parse(typeof firstContent?.text === "string" ? firstContent.text : "{}") as {
        error?: { code?: string; capability?: string };
        evidence?: {
          requestedTool?: string;
          inputPath?: string;
          validationReason?: string;
          expected?: unknown;
          actual?: unknown;
        };
        evidenceLevel?: string;
      };
      assert.deepEqual(result.structuredContent, payload, item.tool);
      assert.equal(payload.error?.code, "validation_failed", item.tool);
      assert.equal(payload.error?.capability, item.capability, item.tool);
      assert.equal(payload.evidence?.requestedTool, item.tool, item.tool);
      assert.equal(payload.evidence?.inputPath, item.inputPath, item.tool);
      assert.equal(payload.evidence?.validationReason, item.reason, item.tool);
      assert.deepEqual(payload.evidence?.expected, item.expected, item.tool);
      assert.equal(payload.evidence?.actual, item.actual, item.tool);
      assert.equal(payload.evidenceLevel, "debug", item.tool);
    }
  } finally {
    await client.close();
    await server.close();
  }
});

test("mcp server close disposes its runtime once", async () => {
  class CountingRuntime extends WindowsControlRuntime {
    disposeCount = 0;

    override async dispose(): Promise<void> {
      this.disposeCount += 1;
      await super.dispose();
    }
  }

  const runtime = new CountingRuntime({});
  const server = createServer({}, runtime);
  await server.close();
  await server.close();
  assert.equal(runtime.disposeCount, 1);
});

test("mcp server reports async runtime dispose errors from transport close", async () => {
  class FailingRuntime extends WindowsControlRuntime {
    disposeCount = 0;

    override async dispose(): Promise<void> {
      this.disposeCount += 1;
      throw new Error("unit dispose failure");
    }
  }

  const runtime = new FailingRuntime({});
  const server = createServer({}, runtime);
  const errors: Error[] = [];
  server.onerror = (error) => {
    errors.push(error);
  };

  server.onclose?.();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(runtime.disposeCount, 1);
  assert.equal(errors[0]?.message, "unit dispose failure");
  await assert.rejects(() => server.close(), /unit dispose failure/);
  assert.equal(runtime.disposeCount, 1);
});

test("mcp server returns compact policy manifest with plan identity contract", async () => {
  const server = createServer({});
  const client = new Client({ name: "unit-mcp-client", version: "0.1.0" });
  const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
  try {
    await Promise.all([
      server.connect(serverTransport),
      client.connect(clientTransport)
    ]);

    const result = await client.callTool({
      name: "capabilities.list",
      arguments: {}
    });
    assert.equal(result.isError, false);
    const content = Array.isArray(result.content) ? result.content : [];
    const firstContent = content[0] as { type?: string; text?: string } | undefined;
    assert.equal(firstContent?.type, "text");
    const payload = JSON.parse(typeof firstContent?.text === "string" ? firstContent.text : "{}") as {
      data?: unknown;
      evidenceLevel?: string;
      summary?: {
        policyManifest?: {
          hiddenToolScope?: string;
          hiddenToolCount?: number;
          hiddenTools?: unknown;
          hiddenToolsPreview?: string[];
          responseControlArgCount?: number;
          responseControlArgsPreview?: string[];
          responseControlArgsExcludedFromPlanIdentity?: boolean;
          planIdentityExcludedArgCount?: number;
          planIdentityExcludedArgs?: unknown;
          planIdentityExcludedArgsPreview?: string[];
          currentProfileGate?: {
            profileGateToolScope?: string;
            excludedExplicitEnvOnlyToolCount?: number;
            excludedExplicitEnvOnlyTools?: unknown;
            excludedExplicitEnvOnlyToolsPreview?: string[];
            allProfileGateableHiddenTools?: boolean;
          };
        };
      };
      outputBudget?: { evidenceLevel?: string; dataIncluded?: boolean };
    };
    assert.equal(payload.evidenceLevel, "summary");
    assert.equal(payload.data, undefined);
    assert.equal(payload.outputBudget?.evidenceLevel, "summary");
    assert.equal(payload.outputBudget?.dataIncluded, false);
    const manifest = payload.summary?.policyManifest;
    assert.equal(manifest?.hiddenToolScope, "profile-gateable-hidden-tools");
    assert.equal(manifest?.hiddenToolCount, HIDDEN_TOOL_NAMES.length);
    assert.equal(manifest?.hiddenTools, undefined);
    assert.deepEqual(manifest?.hiddenToolsPreview, [...HIDDEN_TOOL_NAMES].slice(0, 8));
    assert.equal(manifest?.responseControlArgCount, 2);
    assert.deepEqual(manifest?.responseControlArgsPreview, ["evidenceLevel", "maxOutputTokens"]);
    assert.equal(manifest?.responseControlArgsExcludedFromPlanIdentity, true);
    assert.equal(manifest?.planIdentityExcludedArgCount, 2);
    assert.equal(manifest?.planIdentityExcludedArgs, undefined);
    assert.deepEqual(manifest?.planIdentityExcludedArgsPreview, ["evidenceLevel", "maxOutputTokens"]);
    assert.equal(manifest?.currentProfileGate?.profileGateToolScope, "profile-gateable-hidden-tools");
    assert.equal(manifest?.currentProfileGate?.excludedExplicitEnvOnlyToolCount, 1);
    assert.equal(manifest?.currentProfileGate?.excludedExplicitEnvOnlyTools, undefined);
    assert.deepEqual(manifest?.currentProfileGate?.excludedExplicitEnvOnlyToolsPreview, ["audit.query"]);
    assert.equal(manifest?.currentProfileGate?.allProfileGateableHiddenTools, false);
  } finally {
    await client.close();
    await server.close();
  }
});

test("mcp server keeps env-only audit query hidden while returning compact recovery evidence", async () => {
  const server = createServer({});
  const client = new Client({ name: "unit-mcp-client", version: "0.1.0" });
  const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
  try {
    await Promise.all([
      server.connect(serverTransport),
      client.connect(clientTransport)
    ]);
    const tools = await client.listTools();
    assert.equal(tools.tools.some((tool) => tool.name === "audit.query"), false);

    const result = await client.callTool({
      name: "audit.query",
      arguments: {}
    });
    assert.equal(result.isError, true);
    const content = Array.isArray(result.content) ? result.content : [];
    const firstContent = content[0] as { type?: string; text?: string } | undefined;
    assert.equal(firstContent?.type, "text");
    const payload = JSON.parse(typeof firstContent?.text === "string" ? firstContent.text : "{}") as {
      data?: unknown;
      error?: { code?: string };
      evidence?: {
        explicitEnvOnly?: boolean;
        profileGateable?: boolean;
        profileGateProfileCount?: number;
        profileGateProfiles?: string[];
        profileGateProfilesPreview?: string[];
        recoverySummary?: { nextInputPath?: string; nextInputValue?: string; nextInputFeasible?: boolean; profileGateProfiles?: string[]; profileGateProfileCount?: number; profileGateProfilesPreview?: string[] };
      };
      evidenceLevel?: string;
      outputBudget?: { evidenceLevel?: string; dataIncluded?: boolean };
    };
    assert.equal(payload.evidenceLevel, "summary");
    assert.equal(payload.data, undefined);
    assert.equal(payload.error?.code, "capability_disabled");
    assert.equal(payload.outputBudget?.evidenceLevel, "summary");
    assert.equal(payload.outputBudget?.dataIncluded, false);
    assert.equal(payload.evidence?.explicitEnvOnly, true);
    assert.equal(payload.evidence?.profileGateable, false);
    assert.equal(payload.evidence?.profileGateProfileCount, 0);
    assert.equal(payload.evidence?.profileGateProfiles, undefined);
    assert.deepEqual(payload.evidence?.profileGateProfilesPreview, []);
    assert.equal(payload.evidence?.recoverySummary?.nextInputPath, "env.WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY");
    assert.equal(payload.evidence?.recoverySummary?.nextInputValue, "1");
    assert.equal(payload.evidence?.recoverySummary?.nextInputFeasible, false);
    assert.equal(payload.evidence?.recoverySummary?.profileGateProfiles, undefined);
    assert.equal(payload.evidence?.recoverySummary?.profileGateProfileCount, 0);
    assert.deepEqual(payload.evidence?.recoverySummary?.profileGateProfilesPreview, []);
  } finally {
    await client.close();
    await server.close();
  }
});

test("mcp summary evidence level keeps preflight recovery compact", async () => {
  const runtime = new WindowsControlRuntime({});
  const result = await runtime.runTool("exec.run", { argv: ["whoami"] });
  assert.equal(result.ok, false);
  assert.equal(result.error?.code, "capability_disabled");

  const summary = applyEvidenceLevel(result, "summary");
  assert.equal(summary.data, undefined);
  const planSummary = summary.evidence.planSummary as { status?: string; blockedReason?: string; recommendedAction?: string; plannedTools?: string[]; plannedToolCount?: number; plannedToolsPreview?: string[] };
  assert.equal(planSummary.status, "plan-blocked");
  assert.equal(planSummary.blockedReason, "capability");
  assert.equal(planSummary.recommendedAction, "enable-capability");
  assert.equal(planSummary.plannedTools, undefined);
  assert.equal(planSummary.plannedToolCount, 1);
  assert.deepEqual(planSummary.plannedToolsPreview, ["exec.run"]);
  const auditSummary = summary.evidence.auditSummary as { state?: string; required?: boolean; willWrite?: boolean; written?: boolean; reason?: string };
  assert.equal(auditSummary.state, "skipped-plan-blocked");
  assert.equal(auditSummary.required, false);
  assert.equal(auditSummary.willWrite, false);
  assert.equal(auditSummary.written, false);
  assert.equal(auditSummary.reason, "capability_disabled");
  const recoverySummary = summary.evidence.recoverySummary as { action?: string; recoveryState?: string; nextTool?: string; nextEvidenceLevel?: string; nextInputPath?: string; nextInputValue?: string; nextInputFeasible?: boolean; nextRetryClass?: string; profileGateProfiles?: string[]; profileGateProfileCount?: number; profileGateProfilesPreview?: string[] };
  assert.equal(recoverySummary.action, "refresh-plan");
  assert.equal(recoverySummary.recoveryState, "refresh-plan");
  assert.equal(recoverySummary.nextTool, "same-tool");
  assert.equal(recoverySummary.nextEvidenceLevel, "summary");
  assert.equal(recoverySummary.nextInputPath, "env.WINDOWS_CONTROL_MCP_ENABLE_EXEC");
  assert.equal(recoverySummary.nextInputValue, "1");
  assert.equal(recoverySummary.nextInputFeasible, false);
  assert.equal(recoverySummary.nextRetryClass, "plan-refresh");
  assert.equal(recoverySummary.profileGateProfiles, undefined);
  assert.equal(recoverySummary.profileGateProfileCount, 2);
  assert.deepEqual(recoverySummary.profileGateProfilesPreview, ["system-auto", "dev-auto"]);
  const executionSummary = summary.evidence.executionSummary as { state?: string; stepsRun?: number; failedStep?: string; errorCode?: string };
  assert.equal(executionSummary.state, "blocked");
  assert.equal(executionSummary.stepsRun, 0);
  assert.equal(executionSummary.failedStep, "exec.run");
  assert.equal(executionSummary.errorCode, "capability_disabled");

  const standard = applyEvidenceLevel(result, "standard");
  const standardPlan = standard.evidence.planSummary as { plannedTools?: string[] };
  assert.deepEqual(standardPlan.plannedTools, ["exec.run"]);
});

test("mcp summary evidence level keeps automation.step compact while debug preserves data", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-mcp-summary-"));
  try {
    const runtime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir });
    const result = await runtime.runTool("automation.step", {
      resolve: {
        kind: "point",
        query: { x: 4, y: 5 },
        guardBounds: { left: 0, top: 0, width: 10, height: 10 }
      },
      action: { type: "preview" },
      verify: { expected: { route: "guarded-point", minConfidence: 1, maxStalenessMs: 0, previewCaptureReliable: false } }
    });
    assert.equal(result.ok, true);

    const summary = applyEvidenceLevel(result, "summary");
    assert.equal(summary.evidenceLevel, "summary");
    assert.equal(summary.data, undefined);
    assert.equal(summary.summary?.dryRun, undefined);
    assert.equal(typeof summary.summary?.planId, "string");
    assert.equal(summary.summary?.planAccepted, true);
    assert.equal(summary.summary?.stepResults, undefined);
    assert.equal(summary.summary?.plannedStepResults, undefined);
    assert.equal(summary.summary?.resolvedTarget, undefined);
    assert.equal(summary.summary?.actionResult, undefined);
    assert.equal(summary.summary?.auditRequired, true);
    const summaryAudit = summary.summary?.auditSummary as { state?: string; required?: boolean; willWrite?: boolean; written?: boolean; reason?: string; outcome?: string; auditId?: string };
    assert.equal(summaryAudit.state, "written");
    assert.equal(summaryAudit.required, true);
    assert.equal(summaryAudit.willWrite, true);
    assert.equal(summaryAudit.written, true);
    assert.equal(summaryAudit.reason, "success");
    assert.equal(summaryAudit.outcome, "success");
    assert.equal(typeof summaryAudit.auditId, "string");
    const summaryRecovery = summary.summary?.recoverySummary as { status?: string; action?: string; recoveryState?: string; retryable?: boolean; nextPlanRequired?: boolean };
    assert.equal(summaryRecovery.status, "not-needed");
    assert.equal(summaryRecovery.action, "none");
    assert.equal(summaryRecovery.recoveryState, "not-needed");
    assert.equal(summaryRecovery.retryable, false);
    assert.equal(summaryRecovery.nextPlanRequired, false);
    const summaryExecution = summary.summary?.executionSummary as { state?: string; stepsRun?: number; stoppedAt?: number | null; lastStep?: string };
    assert.equal(summaryExecution.state, "completed");
    assert.equal(summaryExecution.stepsRun, 3);
    assert.equal(summaryExecution.stoppedAt, null);
    assert.equal(summaryExecution.lastStep, "automation.verify");
    assert.equal(summary.summary?.verificationStatus, "passed");
    const summaryPlan = summary.summary?.planSummary as { status?: string; readyToRun?: boolean; willExecute?: boolean; blockedReason?: string | null; recommendedAction?: string; plannedTools?: string[]; plannedToolCount?: number; plannedToolsPreview?: string[]; expectedVerificationRequired?: boolean; expectedCheckCount?: number; expectedCheckNames?: string[]; expectedCheckNameCount?: number; expectedCheckNamesPreview?: string[]; screenshotRequested?: boolean };
    assert.equal(summaryPlan.status, "ready");
    assert.equal(summaryPlan.readyToRun, true);
    assert.equal(summaryPlan.willExecute, true);
    assert.equal(summaryPlan.blockedReason, null);
    assert.equal(summaryPlan.recommendedAction, "execute");
    assert.equal(summaryPlan.plannedTools, undefined);
    assert.equal(summaryPlan.plannedToolCount, 3);
    assert.deepEqual(summaryPlan.plannedToolsPreview, ["target.resolve", "target.preview", "automation.verify"]);
    assert.equal(summaryPlan.expectedVerificationRequired, true);
    assert.equal(summaryPlan.expectedCheckCount, 4);
    assert.equal(summaryPlan.expectedCheckNames, undefined);
    assert.equal(summaryPlan.expectedCheckNameCount, 4);
    assert.deepEqual(summaryPlan.expectedCheckNamesPreview, ["route", "minConfidence", "maxStalenessMs", "previewCaptureReliable"]);
    assert.equal(summaryPlan.screenshotRequested, false);
    const summaryVerification = summary.summary?.verification as { status?: string; checks?: unknown[] };
    assert.equal(summaryVerification.status, "passed");
    assert.equal(summaryVerification.checks, undefined);
    assert.equal(summary.summary?.verificationCheckCount, 4);
    assert.equal(summary.summary?.verificationFailedCount, 0);
    const summaryChecks = summary.summary?.verificationChecks as Array<{ name?: string; passed?: boolean; expected?: unknown; actual?: unknown }>;
    assert.deepEqual(summaryChecks.map((check) => check.name), ["route", "minConfidence", "maxStalenessMs", "previewCaptureReliable"]);
    assert.deepEqual(summaryChecks.map((check) => check.passed), [true, true, true, true]);
    assert.equal("provider" in summaryChecks[0], false);
    const summaryBudget = summary.summary?.budget as { maxSteps?: number; plannedSteps?: number; plannedScreenshots?: number };
    assert.equal(summaryBudget.maxSteps, 4);
    assert.equal(summaryBudget.plannedSteps, 3);
    assert.equal(summaryBudget.plannedScreenshots, 0);
    const summaryTarget = summary.summary?.targetSummary as { route?: string; actionEligible?: boolean; confidence?: number; bounds?: { left?: number; top?: number; width?: number; height?: number } };
    assert.equal(summaryTarget.route, "guarded-point");
    assert.equal(summaryTarget.actionEligible, false);
    assert.equal(summaryTarget.confidence, 1);
    assert.equal(summaryTarget.bounds?.left, 4);
    assert.equal(summaryTarget.bounds?.top, 5);
    assert.equal(summaryTarget.bounds?.width, 1);
    assert.equal(summaryTarget.bounds?.height, 1);
    const summaryAction = summary.summary?.actionSummary as { type?: string; provider?: string; captureReliable?: boolean };
    assert.equal(summaryAction.type, "preview");
    assert.equal(summaryAction.provider, "point-guard");
    assert.equal(summaryAction.captureReliable, false);
    const summaryStep = summary.summary?.stepSummary as { plannedCount?: number; runCount?: number; failedCount?: number; plannedTools?: string[]; runTools?: string[]; lastTool?: string };
    assert.equal(summaryStep.plannedCount, 3);
    assert.equal(summaryStep.runCount, 3);
    assert.equal(summaryStep.failedCount, 0);
    assert.deepEqual(summaryStep.plannedTools, ["target.resolve", "target.preview", "automation.verify"]);
    assert.deepEqual(summaryStep.runTools, ["target.resolve", "target.preview", "automation.verify"]);
    assert.equal(summaryStep.lastTool, "automation.verify");
    const summaryPolicy = summary.summary?.policyClassification as { level?: string; auditRequired?: boolean };
    assert.equal(summaryPolicy.level, "observe-only");
    assert.equal(summaryPolicy.auditRequired, true);
    assert.deepEqual(summary.evidence.auditSummary, summary.summary?.auditSummary);
    assert.deepEqual(summary.evidence.recoverySummary, summary.summary?.recoverySummary);
    assert.deepEqual(summary.evidence.executionSummary, summary.summary?.executionSummary);
    const evidenceStepSummary = summary.evidence.stepSummary as { plannedCount?: number; runCount?: number; failedCount?: number; plannedTools?: string[]; runTools?: string[]; lastTool?: string };
    assert.equal(evidenceStepSummary.plannedCount, 3);
    assert.equal(evidenceStepSummary.runCount, 3);
    assert.equal(evidenceStepSummary.failedCount, 0);
    assert.deepEqual(evidenceStepSummary.plannedTools, ["target.resolve", "target.preview", "automation.verify"]);
    assert.deepEqual(evidenceStepSummary.runTools, ["automation.verify"]);
    assert.equal(evidenceStepSummary.lastTool, "automation.verify");
    assert.equal(summary.evidence.stepResults, undefined);
    assert.equal(summary.evidence.plannedStepResults, undefined);
    assert.equal(summary.evidence.auditPath, undefined);
    assert.equal(summary.evidence.auditPathPresent, true);

    const debug = applyEvidenceLevel(result, "debug");
    assert.equal(debug.evidenceLevel, "debug");
    assert.equal(debug.data?.dryRun, undefined);
    assert.equal(debug.data?.planId, summary.summary?.planId);
    assert.equal(Array.isArray(debug.data?.stepResults), true);
    assert.equal(Array.isArray(debug.data?.plannedStepResults), true);
    assert.equal(debug.data?.verificationStatus, "passed");
    assert.equal(Array.isArray(debug.data?.verificationChecks), true);
    const debugVerification = debug.data?.verification as { checks?: unknown[] };
    assert.equal(Array.isArray(debugVerification.checks), true);
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("mcp summary evidence level bounds verification check previews", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-mcp-check-preview-"));
  try {
    const runtime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir });
    const result = await runtime.runTool("automation.step", {
      resolve: {
        kind: "point",
        query: { x: 4, y: 5 },
        guardBounds: { left: 0, top: 0, width: 10, height: 10 }
      },
      action: { type: "preview" },
      verify: {
        expected: {
          route: "dom",
          actionEligible: true,
          minConfidence: 1.1,
          maxStalenessMs: 0,
          previewCaptureReliable: true,
          actionType: "click",
          actionProvider: "dom"
        }
      }
    });
    assert.equal(result.ok, false);
    assert.equal(result.error?.code, "verification_failed");

    const summary = applyEvidenceLevel(result, "summary");
    assert.equal(summary.data, undefined);
    assert.equal(summary.evidence.verificationStatus, "failed");
    const evidenceAudit = summary.evidence.auditSummary as { state?: string; required?: boolean; willWrite?: boolean; written?: boolean; reason?: string; outcome?: string };
    assert.equal(evidenceAudit.state, "written");
    assert.equal(evidenceAudit.required, true);
    assert.equal(evidenceAudit.willWrite, true);
    assert.equal(evidenceAudit.written, true);
    assert.equal(evidenceAudit.reason, "failure");
    assert.equal(evidenceAudit.outcome, "failure");
    const evidenceRecovery = summary.evidence.recoverySummary as { status?: string; action?: string; retryable?: boolean; reason?: string; failedStep?: string; failedCheckNames?: string[]; failedCheckNameCount?: number; failedCheckNamesPreview?: string[]; nextPlanRequired?: boolean };
    assert.equal(evidenceRecovery.status, "recommended");
    assert.equal(evidenceRecovery.action, "refine-verification");
    assert.equal(evidenceRecovery.retryable, true);
    assert.equal(evidenceRecovery.reason, "verification_failed");
    assert.equal(evidenceRecovery.failedStep, "automation.verify");
    assert.equal(evidenceRecovery.failedCheckNames, undefined);
    assert.equal(evidenceRecovery.failedCheckNameCount, 6);
    assert.deepEqual(evidenceRecovery.failedCheckNamesPreview, ["route", "actionEligible", "minConfidence", "previewCaptureReliable", "actionType", "actionProvider"]);
    assert.equal(evidenceRecovery.nextPlanRequired, false);
    const evidenceExecution = summary.evidence.executionSummary as { state?: string; stepsRun?: number; stoppedAt?: number; failedStep?: string; errorCode?: string; lastStep?: string };
    assert.equal(evidenceExecution.state, "stopped");
    assert.equal(evidenceExecution.stepsRun, 3);
    assert.equal(evidenceExecution.stoppedAt, 2);
    assert.equal(evidenceExecution.failedStep, "automation.verify");
    assert.equal(evidenceExecution.errorCode, "verification_failed");
    assert.equal(evidenceExecution.lastStep, "automation.verify");
    assert.equal(summary.evidence.verificationCheckCount, 7);
    assert.equal(summary.evidence.verificationFailedCount, 6);
    assert.equal(summary.evidence.verificationFailedCheckNames, undefined);
    assert.equal(summary.evidence.verificationFailedCheckNameCount, 6);
    assert.deepEqual(summary.evidence.verificationFailedCheckNamesPreview, ["route", "actionEligible", "minConfidence", "previewCaptureReliable", "actionType", "actionProvider"]);
    const evidenceChecks = summary.evidence.verificationChecks as Array<{ name?: string; passed?: boolean }>;
    assert.equal(evidenceChecks.length, 4);
    assert.deepEqual(evidenceChecks.map((check) => check.name), ["route", "actionEligible", "minConfidence", "maxStalenessMs"]);
    const evidenceStep = summary.evidence.stepSummary as { plannedCount?: number; runCount?: number; failedCount?: number; failedSteps?: Array<{ index?: number; tool?: string; errorCode?: string }> };
    assert.equal(evidenceStep.plannedCount, 3);
    assert.equal(evidenceStep.runCount, 3);
    assert.equal(evidenceStep.failedCount, 1);
    assert.deepEqual(evidenceStep.failedSteps, [{ index: 2, tool: "automation.verify", errorCode: "verification_failed" }]);
    assert.equal(summary.evidence.stepResults, undefined);
    assert.equal(summary.evidence.plannedStepResults, undefined);

    const debug = applyEvidenceLevel(result, "debug");
    const debugChecks = debug.evidence.verificationChecks as unknown[];
    assert.equal(debugChecks.length, 7);
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("mcp summary evidence level keeps action preflight failure compact", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-mcp-action-preflight-"));
  try {
    const runtime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir });
    const result = await runtime.runTool("automation.step", {
      reason: "unit mcp action preflight",
      resolve: {
        kind: "point",
        query: { x: 4, y: 5 },
        guardBounds: { left: 0, top: 0, width: 10, height: 10 }
      },
      action: { type: "click" }
    });
    assert.equal(result.ok, false);
    assert.equal(result.error?.code, "intrusive_fallback_required");

    const summary = applyEvidenceLevel(result, "summary");
    assert.equal(summary.data, undefined);
    assert.equal(summary.evidence.actionEligible, false);
    assert.equal(summary.evidence.actionPreflight, "actionEligibility");
    assert.equal(summary.evidence.route, "guarded-point");
    assert.equal(summary.evidence.stepResults, undefined);
    assert.equal(summary.evidence.auditPath, undefined);
    assert.equal(summary.evidence.auditPathPresent, true);
    const evidenceAudit = summary.evidence.auditSummary as { state?: string; required?: boolean; willWrite?: boolean; written?: boolean; reason?: string; outcome?: string; auditId?: string };
    assert.equal(evidenceAudit.state, "written");
    assert.equal(evidenceAudit.required, true);
    assert.equal(evidenceAudit.willWrite, true);
    assert.equal(evidenceAudit.written, true);
    assert.equal(evidenceAudit.reason, "failure");
    assert.equal(evidenceAudit.outcome, "failure");
    assert.equal(typeof evidenceAudit.auditId, "string");
    const evidenceRecovery = summary.evidence.recoverySummary as { action?: string; recoveryState?: string; reason?: string; failedStep?: string; nextPlanRequired?: boolean; nextInputPath?: string; nextInputPaths?: string[]; nextInputPathCount?: number; nextInputPathsPreview?: string[]; nextInputFeasible?: boolean };
    assert.equal(evidenceRecovery.action, "refine-target");
    assert.equal(evidenceRecovery.recoveryState, "refine-action-target");
    assert.equal(evidenceRecovery.reason, "intrusive_fallback_required");
    assert.equal(evidenceRecovery.failedStep, "action.click");
    assert.equal(evidenceRecovery.nextPlanRequired, false);
    assert.equal(evidenceRecovery.nextInputPath, "resolve.query");
    assert.equal(evidenceRecovery.nextInputPaths, undefined);
    assert.equal(evidenceRecovery.nextInputPathCount, 3);
    assert.deepEqual(evidenceRecovery.nextInputPathsPreview, ["resolve.kind", "resolve.query", "action.type"]);
    assert.equal(evidenceRecovery.nextInputFeasible, false);
    const evidenceExecution = summary.evidence.executionSummary as { state?: string; stepsRun?: number; stoppedAt?: number; failedStep?: string; errorCode?: string; lastStep?: string };
    assert.equal(evidenceExecution.state, "stopped");
    assert.equal(evidenceExecution.stepsRun, 2);
    assert.equal(evidenceExecution.stoppedAt, 1);
    assert.equal(evidenceExecution.failedStep, "action.click");
    assert.equal(evidenceExecution.errorCode, "intrusive_fallback_required");
    assert.equal(evidenceExecution.lastStep, "action.click");
    const evidenceStep = summary.evidence.stepSummary as { plannedCount?: number; runCount?: number; failedCount?: number; failedSteps?: Array<{ index?: number; tool?: string; errorCode?: string }> };
    assert.equal(evidenceStep.plannedCount, 2);
    assert.equal(evidenceStep.runCount, 2);
    assert.equal(evidenceStep.failedCount, 1);
    assert.deepEqual(evidenceStep.failedSteps, [{ index: 1, tool: "action.click", errorCode: "intrusive_fallback_required" }]);

    const debug = applyEvidenceLevel(result, "debug");
    assert.equal(Array.isArray(debug.evidence.stepResults), true);
    assert.equal(typeof debug.evidence.auditPath, "string");
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("mcp summary evidence level bounds target refinement path previews", async () => {
  const runtime = new WindowsControlRuntime({});
  const runtimeHooks = runtime as unknown as {
    targetResolve: (...args: unknown[]) => unknown;
  };
  runtimeHooks.targetResolve = () => ({
    ok: false,
    capability: "target.resolve",
    provider: "dom",
    durationMs: 1,
    traceId: "trace-mcp-target-refinement",
    stalenessMs: 0,
    warnings: [],
    evidence: { provider: "dom" },
    error: {
      code: "target_not_found",
      message: "DOM target was not found",
      capability: "target.resolve",
      provider: "dom",
      recoverable: true,
      nextAction: "Refine selector/text/role."
    }
  });

  const result = await runtime.runTool("automation.step", {
    resolve: {
      kind: "dom",
      query: { selector: "#missing", text: "Save" }
    },
    action: { type: "preview" }
  });
  assert.equal(result.ok, false);
  const summary = applyEvidenceLevel(result, "summary");
  const recoverySummary = summary.evidence.recoverySummary as { nextInputPaths?: string[]; nextInputPathCount?: number; nextInputPathsPreview?: string[] };
  assert.equal(recoverySummary.nextInputPaths, undefined);
  assert.equal(recoverySummary.nextInputPathCount, 5);
  assert.deepEqual(recoverySummary.nextInputPathsPreview, ["resolve.kind", "resolve.query.selector", "resolve.query.text", "resolve.query.role", "action.type"]);

  const debug = applyEvidenceLevel(result, "debug");
  const debugRecovery = debug.evidence.recoverySummary as { nextInputPaths?: string[] };
  assert.deepEqual(debugRecovery.nextInputPaths, ["resolve.kind", "resolve.query.selector", "resolve.query.text", "resolve.query.role", "action.type"]);
});

test("mcp summary evidence level exposes scalar provider diagnostic input hints", async () => {
  const runtime = new WindowsControlRuntime({});
  const runtimeHooks = runtime as unknown as {
    targetResolve: (...args: unknown[]) => unknown;
  };
  runtimeHooks.targetResolve = () => ({
    ok: false,
    capability: "target.resolve",
    provider: "windows-host",
    durationMs: 1,
    traceId: "trace-mcp-provider-diagnostic-input",
    stalenessMs: 0,
    warnings: [],
    evidence: { provider: "windows-host" },
    error: {
      code: "provider_unavailable",
      message: "provider unavailable",
      capability: "target.resolve",
      provider: "windows-host",
      recoverable: true,
      nextAction: "Check provider.health."
    }
  });

  const result = await runtime.runTool("automation.step", {
    resolve: {
      kind: "uia",
      query: { name: "Save" }
    },
    action: { type: "click" }
  });
  assert.equal(result.ok, false);

  const summary = applyEvidenceLevel(result, "summary");
  const recoverySummary = summary.evidence.recoverySummary as { nextDiagnosticTool?: string; nextDiagnosticInputPath?: string; nextDiagnosticInputValue?: string; nextDiagnosticInputFeasible?: boolean; nextDiagnosticProviders?: string[]; nextDiagnosticProviderCount?: number; nextDiagnosticProvidersPreview?: string[] };
  assert.equal(recoverySummary.nextDiagnosticTool, "provider.health");
  assert.equal(recoverySummary.nextDiagnosticInputPath, "providers");
  assert.equal(recoverySummary.nextDiagnosticInputValue, "windows-host");
  assert.equal(recoverySummary.nextDiagnosticInputFeasible, true);
  assert.equal(recoverySummary.nextDiagnosticProviders, undefined);
  assert.equal(recoverySummary.nextDiagnosticProviderCount, 1);
  assert.deepEqual(recoverySummary.nextDiagnosticProvidersPreview, ["windows-host"]);
});

test("mcp summary evidence level keeps workflow failure recovery compact", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-mcp-workflow-failure-"));
  try {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW: "1",
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    });
    const result = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit mcp workflow failure",
      steps: [
        { tool: "health", arguments: {} },
        { tool: "observe.snapshot", arguments: { sessionId: "missing" } }
      ]
    });
    assert.equal(result.ok, false);
    assert.equal(result.error?.code, "target_not_found");

    const summary = applyEvidenceLevel(result, "summary");
    assert.equal(summary.data, undefined);
    assert.equal(summary.evidence.stepResults, undefined);
    assert.equal(summary.evidence.auditPath, undefined);
    assert.equal(summary.evidence.auditPathPresent, true);
    const recoverySummary = summary.evidence.recoverySummary as { action?: string; nextTool?: string; nextEvidenceLevel?: string; failedStep?: string };
    assert.equal(recoverySummary.action, "inspect-step-results");
    assert.equal(recoverySummary.nextTool, "workflow.run");
    assert.equal(recoverySummary.nextEvidenceLevel, "standard");
    assert.equal(recoverySummary.failedStep, "observe.snapshot");
    const executionSummary = summary.evidence.executionSummary as { state?: string; stepsRun?: number; stoppedAt?: number; failedStep?: string; errorCode?: string };
    assert.equal(executionSummary.state, "stopped");
    assert.equal(executionSummary.stepsRun, 2);
    assert.equal(executionSummary.stoppedAt, 1);
    assert.equal(executionSummary.failedStep, "observe.snapshot");
    assert.equal(executionSummary.errorCode, "target_not_found");
    const stepSummary = summary.evidence.stepSummary as { plannedCount?: number; runCount?: number; failedCount?: number; failedSteps?: Array<{ index?: number; tool?: string; errorCode?: string }> };
    assert.equal(stepSummary.plannedCount, 2);
    assert.equal(stepSummary.runCount, 2);
    assert.equal(stepSummary.failedCount, 1);
    assert.deepEqual(stepSummary.failedSteps, [{ index: 1, tool: "observe.snapshot", errorCode: "target_not_found" }]);

    const standard = applyEvidenceLevel(result, "standard");
    assert.equal(Array.isArray(standard.evidence.stepResults), true);
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("mcp summary evidence level keeps automation.step plan gate compact", async () => {
  const runtime = new WindowsControlRuntime({});
  const args = {
    resolve: {
      kind: "point",
      query: { x: 4, y: 5 },
      guardBounds: { left: 0, top: 0, width: 10, height: 10 }
    },
    action: { type: "preview" }
  };
  const planned = await runtime.runTool("automation.step", {
    ...args,
    dryRun: true,
    reason: "unit mcp step dry run"
  });
  assert.equal(planned.ok, true);
  const drySummary = applyEvidenceLevel(planned, "summary");
  assert.equal(drySummary.data, undefined);
  assert.equal(drySummary.evidence.planId, planned.data?.planId);
  assert.equal(drySummary.evidence.auditPath, undefined);
  assert.equal(drySummary.evidence.auditPathPresent, undefined);
  assert.equal(drySummary.evidence.dryRun, true);
  const dryPlan = drySummary.evidence.planSummary as { status?: string; readyToRun?: boolean; willExecute?: boolean; plannedToolCount?: number; plannedToolsPreview?: string[] };
  assert.equal(dryPlan.status, "ready");
  assert.equal(dryPlan.readyToRun, true);
  assert.equal(dryPlan.willExecute, false);
  assert.equal(dryPlan.plannedToolCount, 2);
  assert.deepEqual(dryPlan.plannedToolsPreview, ["target.resolve", "target.preview"]);
  const dryRecovery = drySummary.evidence.recoverySummary as { action?: string; nextTool?: string; nextInputPath?: string; nextInputValue?: string; nextInputFeasible?: boolean; nextRetryClass?: string };
  assert.equal(dryRecovery.action, "submit-plan");
  assert.equal(dryRecovery.nextTool, "automation.step");
  assert.equal(dryRecovery.nextInputPath, "expectedPlanId");
  assert.equal(dryRecovery.nextInputValue, planned.data?.planId);
  assert.equal(dryRecovery.nextInputFeasible, true);
  assert.equal(dryRecovery.nextRetryClass, "plan-refresh");
  const dryStepSummary = drySummary.evidence.stepSummary as { plannedCount?: number; runCount?: number; failedCount?: number; plannedTools?: string[] };
  assert.equal(dryStepSummary.plannedCount, 2);
  assert.equal(dryStepSummary.runCount, 0);
  assert.equal(dryStepSummary.failedCount, 0);
  assert.deepEqual(dryStepSummary.plannedTools, ["target.resolve", "target.preview"]);

  const rejected = await runtime.runTool("automation.step", {
    ...args,
    expectedPlanId: "unit-mcp-step-plan-mismatch"
  });
  assert.equal(rejected.ok, false);
  const rejectedSummary = applyEvidenceLevel(rejected, "summary");
  assert.equal(rejectedSummary.data, undefined);
  assert.equal(rejectedSummary.evidence.planId, rejected.evidence.planId);
  assert.equal(rejectedSummary.evidence.expectedPlanId, "unit-mcp-step-plan-mismatch");
  assert.equal(rejectedSummary.evidence.planAccepted, false);
  assert.equal(rejectedSummary.evidence.auditPath, undefined);
  assert.equal(rejectedSummary.evidence.auditPathPresent, undefined);
  const rejectedPlan = rejectedSummary.evidence.planSummary as { status?: string; blockedReason?: string; recommendedAction?: string; plannedToolCount?: number; plannedToolsPreview?: string[] };
  assert.equal(rejectedPlan.status, "plan-blocked");
  assert.equal(rejectedPlan.blockedReason, "expectedPlanId");
  assert.equal(rejectedPlan.recommendedAction, "refresh-plan");
  assert.equal(rejectedPlan.plannedToolCount, 2);
  assert.deepEqual(rejectedPlan.plannedToolsPreview, ["target.resolve", "target.preview"]);
  const rejectedRecovery = rejectedSummary.evidence.recoverySummary as { action?: string; nextTool?: string; nextInputPath?: string; nextInputValue?: string; nextInputFeasible?: boolean; nextRetryClass?: string; failedStep?: string };
  assert.equal(rejectedRecovery.action, "refresh-plan");
  assert.equal(rejectedRecovery.nextTool, "automation.step");
  assert.equal(rejectedRecovery.nextInputPath, "expectedPlanId");
  assert.equal(rejectedRecovery.nextInputValue, rejected.evidence.planId);
  assert.equal(rejectedRecovery.nextInputFeasible, true);
  assert.equal(rejectedRecovery.nextRetryClass, "plan-refresh");
  assert.equal(rejectedRecovery.failedStep, "plan");
  const rejectedExecution = rejectedSummary.evidence.executionSummary as { state?: string; stepsRun?: number; failedStep?: string; errorCode?: string };
  assert.equal(rejectedExecution.state, "blocked");
  assert.equal(rejectedExecution.stepsRun, 0);
  assert.equal(rejectedExecution.failedStep, "plan");
  assert.equal(rejectedExecution.errorCode, "validation_failed");
});

test("mcp summary evidence level keeps workflow plan gate compact", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-mcp-workflow-plan-gate-"));
  try {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW: "1",
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    });
    const planned = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit mcp workflow dry run",
      dryRun: true,
      steps: [
        { tool: "health", arguments: {} },
        { tool: "capabilities.list", arguments: {} }
      ]
    });
    assert.equal(planned.ok, true);
    const drySummary = applyEvidenceLevel(planned, "summary");
    assert.equal(drySummary.data, undefined);
    assert.equal(drySummary.evidence.auditPath, undefined);
    assert.equal(drySummary.evidence.auditPathPresent, undefined);
    assert.equal(drySummary.evidence.dryRun, true);
    const dryRecovery = drySummary.evidence.recoverySummary as { action?: string; nextTool?: string; nextInputPath?: string; nextInputValue?: string; nextInputFeasible?: boolean; nextRetryClass?: string };
    assert.equal(dryRecovery.action, "submit-plan");
    assert.equal(dryRecovery.nextTool, "workflow.run");
    assert.equal(dryRecovery.nextInputPath, "expectedPlanId");
    assert.equal(dryRecovery.nextInputValue, planned.data?.planId);
    assert.equal(dryRecovery.nextInputFeasible, true);
    assert.equal(dryRecovery.nextRetryClass, "plan-refresh");
    const dryStepSummary = drySummary.evidence.stepSummary as { plannedCount?: number; runCount?: number; failedCount?: number; plannedTools?: string[] };
    assert.equal(dryStepSummary.plannedCount, 2);
    assert.equal(dryStepSummary.runCount, 0);
    assert.equal(dryStepSummary.failedCount, 0);
    assert.deepEqual(dryStepSummary.plannedTools, ["health", "capabilities.list"]);

    const rejected = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit mcp workflow reject",
      expectedPlanId: planned.data?.planId,
      steps: [
        { tool: "health", arguments: {} }
      ]
    });
    assert.equal(rejected.ok, false);
    const rejectedSummary = applyEvidenceLevel(rejected, "summary");
    assert.equal(rejectedSummary.data, undefined);
    assert.equal(rejectedSummary.evidence.auditPath, undefined);
    assert.equal(rejectedSummary.evidence.auditPathPresent, undefined);
    assert.equal(rejectedSummary.evidence.planAccepted, false);
    const rejectedPlan = rejectedSummary.evidence.planSummary as { status?: string; blockedReason?: string; plannedToolCount?: number; plannedToolsPreview?: string[] };
    assert.equal(rejectedPlan.status, "plan-blocked");
    assert.equal(rejectedPlan.blockedReason, "expectedPlanId");
    assert.equal(rejectedPlan.plannedToolCount, 1);
    assert.deepEqual(rejectedPlan.plannedToolsPreview, ["health"]);
    const rejectedRecovery = rejectedSummary.evidence.recoverySummary as { action?: string; nextTool?: string; nextInputPath?: string; nextInputValue?: string; nextRetryClass?: string; failedStep?: string };
    assert.equal(rejectedRecovery.action, "refresh-plan");
    assert.equal(rejectedRecovery.nextTool, "workflow.run");
    assert.equal(rejectedRecovery.nextInputPath, "expectedPlanId");
    assert.equal(rejectedRecovery.nextInputValue, rejected.evidence.planId);
    assert.equal(rejectedRecovery.nextRetryClass, "plan-refresh");
    assert.equal(rejectedRecovery.failedStep, "plan");
    const standard = applyEvidenceLevel(rejected, "standard");
    assert.equal(standard.evidence.expectedPlanId, planned.data?.planId);
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("mcp summary evidence level keeps workflow preflight gates compact", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-mcp-workflow-preflight-"));
  try {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW: "1",
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    });
    const denied = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit mcp workflow allowlist",
      steps: [
        { tool: "pointer.click", arguments: { x: 1, y: 1 } }
      ]
    });
    assert.equal(denied.ok, false);
    const deniedSummary = applyEvidenceLevel(denied, "summary");
    assert.equal(deniedSummary.data, undefined);
    assert.equal(deniedSummary.evidence.auditPath, undefined);
    const deniedPlan = deniedSummary.evidence.planSummary as { status?: string; blockedReason?: string; recommendedAction?: string; plannedTools?: string[]; plannedToolCount?: number; plannedToolsPreview?: string[] };
    assert.equal(deniedPlan.status, "plan-blocked");
    assert.equal(deniedPlan.blockedReason, "automationProfile");
    assert.equal(deniedPlan.recommendedAction, "refresh-plan");
    assert.equal(deniedPlan.plannedTools, undefined);
    assert.equal(deniedPlan.plannedToolCount, 1);
    assert.deepEqual(deniedPlan.plannedToolsPreview, ["pointer.click"]);
    const deniedRecovery = deniedSummary.evidence.recoverySummary as { action?: string; nextTool?: string; nextInputPath?: string; nextInputValue?: string; nextInputFeasible?: boolean; nextRetryClass?: string; failedStep?: string };
    assert.equal(deniedRecovery.action, "refresh-plan");
    assert.equal(deniedRecovery.nextTool, "workflow.run");
    assert.equal(deniedRecovery.nextInputPath, "automationProfile");
    assert.equal(deniedRecovery.nextInputValue, "dev-auto");
    assert.equal(deniedRecovery.nextInputFeasible, false);
    assert.equal(deniedRecovery.nextRetryClass, "plan-refresh");
    assert.equal(deniedRecovery.failedStep, "steps.0.tool");

    const profileBlocked = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit mcp workflow profile",
      steps: [
        { tool: "exec.run", arguments: { argv: [process.execPath, "-e", "console.log('blocked')"] } }
      ]
    });
    assert.equal(profileBlocked.ok, false);
    const profileSummary = applyEvidenceLevel(profileBlocked, "summary");
    assert.equal(profileSummary.evidence.auditPath, undefined);
    const profilePlan = profileSummary.evidence.planSummary as { status?: string; blockedReason?: string; recommendedAction?: string; plannedToolCount?: number; plannedToolsPreview?: string[] };
    assert.equal(profilePlan.status, "plan-blocked");
    assert.equal(profilePlan.blockedReason, "automationProfile");
    assert.equal(profilePlan.recommendedAction, "refresh-plan");
    assert.equal(profilePlan.plannedToolCount, 1);
    assert.deepEqual(profilePlan.plannedToolsPreview, ["exec.run"]);
    const profileRecovery = profileSummary.evidence.recoverySummary as { action?: string; nextTool?: string; nextInputPath?: string; nextInputValue?: string; nextInputFeasible?: boolean; nextRetryClass?: string; failedStep?: string };
    assert.equal(profileRecovery.action, "refresh-plan");
    assert.equal(profileRecovery.nextTool, "workflow.run");
    assert.equal(profileRecovery.nextInputPath, "automationProfile");
    assert.equal(profileRecovery.nextInputValue, "system-auto");
    assert.equal(profileRecovery.nextInputFeasible, false);
    assert.equal(profileRecovery.nextRetryClass, "plan-refresh");
    assert.equal(profileRecovery.failedStep, "steps.0.tool");

    const standard = applyEvidenceLevel(denied, "standard");
    const standardPlan = standard.evidence.planSummary as { plannedTools?: string[] };
    assert.deepEqual(standardPlan.plannedTools, ["pointer.click"]);
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("mcp summary evidence level keeps automation.step replay compact", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-mcp-step-replay-"));
  try {
    const runtime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir });
    const args = {
      idempotencyKey: "unit-mcp-step-replay",
      reason: "unit mcp step replay",
      resolve: {
        kind: "point",
        query: { x: 4, y: 5 },
        guardBounds: { left: 0, top: 0, width: 20, height: 20 }
      },
      action: { type: "preview" },
      verify: { expected: { route: "guarded-point" } }
    };
    const first = await runtime.runTool("automation.step", args);
    assert.equal(first.ok, true);
    const firstAuditId = (first.evidence.auditSummary as { auditId?: string }).auditId;
    assert.equal(typeof firstAuditId, "string");

    const replay = await runtime.runTool("automation.step", args);
    assert.equal(replay.ok, true);
    const replaySummary = applyEvidenceLevel(replay, "summary");
    assert.equal(replaySummary.data, undefined);
    assert.equal(replaySummary.evidence.replay, true);
    assert.equal(replaySummary.evidence.sourceAuditId, firstAuditId);
    assert.equal(replaySummary.evidence.auditPath, undefined);
    assert.equal(replaySummary.evidence.auditPathPresent, undefined);
    assert.equal(replaySummary.evidence.stepResults, undefined);
    const replayPlan = replaySummary.evidence.planSummary as { status?: string; recommendedAction?: string; plannedToolCount?: number; plannedToolsPreview?: string[] };
    assert.equal(replayPlan.status, "replay");
    assert.equal(replayPlan.recommendedAction, "use-replay");
    assert.equal(replayPlan.plannedToolCount, 3);
    assert.deepEqual(replayPlan.plannedToolsPreview, ["target.resolve", "target.preview", "automation.verify"]);
    const replayAudit = replaySummary.evidence.auditSummary as { state?: string; willWrite?: boolean; written?: boolean; reason?: string };
    assert.equal(replayAudit.state, "replay-not-written");
    assert.equal(replayAudit.willWrite, false);
    assert.equal(replayAudit.written, false);
    assert.equal(replayAudit.reason, "idempotency-replay");
    const replayRecovery = replaySummary.evidence.recoverySummary as { action?: string; recoveryState?: string; nextRetryClass?: string };
    assert.equal(replayRecovery.action, "use-replay");
    assert.equal(replayRecovery.recoveryState, "use-replay");
    assert.equal(replayRecovery.nextRetryClass, "none");

    const changed = await runtime.runTool("automation.step", {
      ...args,
      reason: "unit mcp step replay changed",
      resolve: {
        kind: "point",
        query: { x: 5, y: 5 },
        guardBounds: { left: 0, top: 0, width: 20, height: 20 }
      }
    });
    assert.equal(changed.ok, false);
    const changedSummary = applyEvidenceLevel(changed, "summary");
    assert.equal(changedSummary.data, undefined);
    assert.equal(changedSummary.evidence.replay, false);
    assert.equal(changedSummary.evidence.previousPlanId, first.data?.planId);
    assert.equal(changedSummary.evidence.sourceAuditId, firstAuditId);
    assert.equal(changedSummary.evidence.auditPath, undefined);
    assert.equal(changedSummary.evidence.auditPathPresent, undefined);
    const changedPlan = changedSummary.evidence.planSummary as { status?: string; blockedReason?: string; recommendedAction?: string };
    assert.equal(changedPlan.status, "plan-blocked");
    assert.equal(changedPlan.blockedReason, "idempotencyKey");
    assert.equal(changedPlan.recommendedAction, "change-idempotency-key");
    const changedRecovery = changedSummary.evidence.recoverySummary as { action?: string; recoveryState?: string; nextTool?: string; nextInputPath?: string; nextInputValue?: null; nextInputFeasible?: boolean; nextRetryClass?: string; failedStep?: string };
    assert.equal(changedRecovery.action, "change-idempotency-key");
    assert.equal(changedRecovery.recoveryState, "idempotency-conflict");
    assert.equal(changedRecovery.nextTool, "automation.step");
    assert.equal(changedRecovery.nextInputPath, "idempotencyKey");
    assert.equal(changedRecovery.nextInputValue, null);
    assert.equal(changedRecovery.nextInputFeasible, false);
    assert.equal(changedRecovery.nextRetryClass, "idempotency-refresh");
    assert.equal(changedRecovery.failedStep, "plan");
    const standard = applyEvidenceLevel(changed, "standard");
    assert.equal(standard.evidence.previousPlanId, first.data?.planId);
    assert.equal(standard.evidence.sourceAuditId, firstAuditId);
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("mcp summary evidence level keeps workflow replay compact", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-mcp-workflow-replay-"));
  try {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW: "1",
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    });
    const args = {
      acknowledgeIntrusive: true,
      reason: "unit mcp workflow replay",
      idempotencyKey: "unit-mcp-workflow-replay",
      steps: [
        { tool: "health", arguments: {} },
        { tool: "capabilities.list", arguments: {} }
      ]
    };
    const first = await runtime.runTool("workflow.run", args);
    assert.equal(first.ok, true);
    const firstAuditId = (first.evidence.auditSummary as { auditId?: string }).auditId;
    assert.equal(typeof firstAuditId, "string");
    const replay = await runtime.runTool("workflow.run", args);
    assert.equal(replay.ok, true);
    const replaySummary = applyEvidenceLevel(replay, "summary");
    assert.equal(replaySummary.data, undefined);
    assert.equal(replaySummary.evidence.replay, true);
    assert.equal(replaySummary.evidence.sourceAuditId, firstAuditId);
    assert.equal(replaySummary.evidence.auditPath, undefined);
    assert.equal(replaySummary.evidence.auditPathPresent, undefined);
    assert.equal(replaySummary.evidence.stepResults, undefined);
    const replayPlan = replaySummary.evidence.planSummary as { status?: string; recommendedAction?: string; plannedToolCount?: number; plannedToolsPreview?: string[] };
    assert.equal(replayPlan.status, "replay");
    assert.equal(replayPlan.recommendedAction, "use-replay");
    assert.equal(replayPlan.plannedToolCount, 2);
    assert.deepEqual(replayPlan.plannedToolsPreview, ["health", "capabilities.list"]);
    const replayAudit = replaySummary.evidence.auditSummary as { state?: string; willWrite?: boolean; written?: boolean; reason?: string };
    assert.equal(replayAudit.state, "replay-not-written");
    assert.equal(replayAudit.willWrite, false);
    assert.equal(replayAudit.written, false);
    assert.equal(replayAudit.reason, "idempotency-replay");
    const replayRecovery = replaySummary.evidence.recoverySummary as { action?: string; nextTool?: string; nextRetryClass?: string };
    assert.equal(replayRecovery.action, "use-replay");
    assert.equal(replayRecovery.nextTool, "workflow.run");
    assert.equal(replayRecovery.nextRetryClass, "none");

    const changed = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit mcp workflow replay changed",
      idempotencyKey: "unit-mcp-workflow-replay",
      steps: [
        { tool: "health", arguments: {} }
      ]
    });
    assert.equal(changed.ok, false);
    const changedSummary = applyEvidenceLevel(changed, "summary");
    assert.equal(changedSummary.data, undefined);
    assert.equal(changedSummary.evidence.replay, false);
    assert.equal(changedSummary.evidence.sourceAuditId, firstAuditId);
    assert.equal(changedSummary.evidence.auditPath, undefined);
    const changedPlan = changedSummary.evidence.planSummary as { status?: string; blockedReason?: string; recommendedAction?: string };
    assert.equal(changedPlan.status, "plan-blocked");
    assert.equal(changedPlan.blockedReason, "idempotencyKey");
    assert.equal(changedPlan.recommendedAction, "change-idempotency-key");
    const changedRecovery = changedSummary.evidence.recoverySummary as { action?: string; nextTool?: string; nextInputPath?: string; nextInputFeasible?: boolean; nextRetryClass?: string; failedStep?: string };
    assert.equal(changedRecovery.action, "change-idempotency-key");
    assert.equal(changedRecovery.nextTool, "workflow.run");
    assert.equal(changedRecovery.nextInputPath, "idempotencyKey");
    assert.equal(changedRecovery.nextInputFeasible, false);
    assert.equal(changedRecovery.nextRetryClass, "idempotency-refresh");
    assert.equal(changedRecovery.failedStep, "plan");
    const standard = applyEvidenceLevel(changed, "standard");
    assert.equal(standard.evidence.previousPlanId, first.data?.planId);
    assert.equal(standard.evidence.sourceAuditId, firstAuditId);
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});
