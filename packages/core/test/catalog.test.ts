import assert from "node:assert/strict";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { join } from "node:path";
import { tmpdir } from "node:os";
import test from "node:test";

import { DEFAULT_TOOL_NAMES, HIDDEN_TOOL_NAMES, WindowsControlRuntime } from "../src/index.js";

test("default tools list is exact and ordered", () => {
  const runtime = new WindowsControlRuntime({});
  assert.deepEqual(runtime.listTools().map((tool) => tool.name), [...DEFAULT_TOOL_NAMES]);
});

test("hidden tools are not visible by default", () => {
  const runtime = new WindowsControlRuntime({});
  const visible = new Set(runtime.listTools().map((tool) => tool.name));
  for (const name of HIDDEN_TOOL_NAMES) {
    assert.equal(visible.has(name), false, `${name} should be hidden`);
  }
});

test("hidden tool direct call returns capability_disabled", async () => {
  const runtime = new WindowsControlRuntime({});
  const result = await runtime.runTool("exec.run", { argv: ["whoami"] });
  assert.equal(result.ok, false);
  assert.equal(result.error?.code, "capability_disabled");
});

test("enabled intrusive tool requires acknowledgement", async () => {
  const runtime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_ENABLE_EXEC: "1" });
  const result = await runtime.runTool("exec.run", { argv: ["whoami"] });
  assert.equal(result.ok, false);
  assert.equal(result.error?.code, "intrusive_ack_required");
});

test("enabled intrusive tool requires a reason", async () => {
  const runtime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_ENABLE_EXEC: "1" });
  const result = await runtime.runTool("exec.run", {
    argv: [process.execPath, "-e", "console.log('ok')"],
    acknowledgeIntrusive: true
  });
  assert.equal(result.ok, false);
  assert.equal(result.error?.code, "intrusive_ack_required");
});

test("exec.run uses argv-only execution when enabled and acknowledged", async () => {
  const runtime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_ENABLE_EXEC: "1" });
  const result = await runtime.runTool("exec.run", {
    argv: [process.execPath, "-e", "console.log('argv-only')"],
    acknowledgeIntrusive: true,
    reason: "unit test"
  });
  assert.equal(result.ok, true);
  assert.equal(result.evidence.shell, false);
  assert.equal(result.data?.execution && typeof result.data.execution === "object", true);
  const execution = result.data?.execution as { stdout?: string; shell?: boolean };
  assert.equal(execution.shell, false);
  assert.equal(execution.stdout?.trim(), "argv-only");
});

test("trusted full-auto profile exposes optional tools and waives per-call acknowledgement", async () => {
  const runtime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO: "1" });
  const visible = new Set(runtime.listTools().map((tool) => tool.name));
  for (const name of HIDDEN_TOOL_NAMES) {
    assert.equal(visible.has(name), true, `${name} should be visible in trusted full-auto`);
  }

  const exec = await runtime.runTool("exec.run", {
    argv: [process.execPath, "-e", "console.log('full-auto')"]
  });
  assert.equal(exec.ok, true);
  assert.equal(exec.evidence.trustedFullAuto, true);
  const execution = exec.data?.execution as { stdout?: string; shell?: boolean };
  assert.equal(execution.shell, false);
  assert.equal(execution.stdout?.trim(), "full-auto");

  const workflow = await runtime.runTool("workflow.run", {
    steps: [
      { tool: "health", arguments: {} },
      { tool: "capabilities.list", arguments: {} }
    ]
  });
  assert.equal(workflow.ok, true);
  assert.equal(workflow.evidence.trustedFullAuto, true);
  assert.equal(workflow.data?.stepsRun, 2);
});

test("admin.request writes pending request without elevation", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-admin-"));
  try {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_ENABLE_ADMIN_REQUEST: "1",
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    });
    const result = await runtime.runTool("admin.request", {
      action: "inspect service state",
      acknowledgeIntrusive: true,
      reason: "unit test"
    });
    assert.equal(result.ok, true);
    assert.equal(result.evidence.noElevationPerformed, true);
    const path = (result.data as { path: string }).path;
    const written = JSON.parse(await readFile(path, "utf8"));
    assert.equal(written.status, "pending");
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("workflow.run enforces allowlist and runs serial steps", async () => {
  const runtime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW: "1" });
  const ok = await runtime.runTool("workflow.run", {
    acknowledgeIntrusive: true,
    reason: "unit test",
    steps: [
      { tool: "health", arguments: {} },
      { tool: "capabilities.list", arguments: {} }
    ]
  });
  assert.equal(ok.ok, true);
  assert.equal(ok.data?.stepsRun, 2);

  const denied = await runtime.runTool("workflow.run", {
    acknowledgeIntrusive: true,
    reason: "unit test",
    steps: [
      { tool: "pointer.click", arguments: { x: 1, y: 1 } }
    ]
  });
  assert.equal(denied.ok, false);
  assert.equal(denied.error?.code, "validation_failed");
});

test("guarded point target resolves but is not action eligible", async () => {
  const runtime = new WindowsControlRuntime({});
  const result = await runtime.runTool("target.resolve", {
    kind: "point",
    query: { x: 10, y: 20 },
    guardBounds: { left: 0, top: 0, width: 50, height: 50 }
  });
  assert.equal(result.ok, true);
  assert.equal(result.data?.actionEligible, false);
});
