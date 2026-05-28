import assert from "node:assert/strict";
import test from "node:test";

import { DEFAULT_TOOL_NAMES, WindowsControlRuntime } from "@windows-control-mcp/core";

test("mcp runtime exposes only the default catalog by default", () => {
  const runtime = new WindowsControlRuntime({});
  assert.deepEqual(runtime.listTools().map((tool) => tool.name), [...DEFAULT_TOOL_NAMES]);
});

test("mcp call path returns json tool result", async () => {
  const runtime = new WindowsControlRuntime({});
  const result = await runtime.runTool("health", {});
  assert.equal(result.ok, true);
  assert.equal(result.capability, "core.health");
  assert.equal(result.data?.agentAutoStart, false);
});
