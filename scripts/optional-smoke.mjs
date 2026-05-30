import assert from "node:assert/strict";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { HIDDEN_TOOL_NAMES, WindowsControlRuntime } from "../packages/core/dist/src/index.js";

function log(step, data = {}) {
  console.log(JSON.stringify({ step, ...data }));
}

const hiddenRuntime = new WindowsControlRuntime({});
for (const name of HIDDEN_TOOL_NAMES) {
  const result = await hiddenRuntime.runTool(name, {});
  assert.equal(result.ok, false, `${name} should fail when hidden`);
  assert.equal(result.error?.code, "capability_disabled", `${name} should be capability_disabled`);
}
log("hidden-capabilities-ok", { count: HIDDEN_TOOL_NAMES.length });

const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-optional-"));
try {
  const execRuntime = new WindowsControlRuntime({
    WINDOWS_CONTROL_MCP_ENABLE_EXEC: "1",
    WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
  });
  const execMissingAck = await execRuntime.runTool("exec.run", {
    argv: [process.execPath, "-e", "console.log('nope')"]
  });
  assert.equal(execMissingAck.ok, false);
  assert.equal(execMissingAck.error?.code, "intrusive_ack_required");

  const execResult = await execRuntime.runTool("exec.run", {
    argv: [process.execPath, "-e", "console.log('optional-smoke')"],
    acknowledgeIntrusive: true,
    reason: "optional smoke"
  });
  assert.equal(execResult.ok, true);
  assert.equal(execResult.evidence.argvOnly, true);
  assert.equal(typeof execResult.evidence.auditPath, "string");
  assert.equal(execResult.data.execution.shell, false);
  assert.equal(execResult.data.execution.stdout.trim(), "optional-smoke");
  log("exec-run-ok", { stdout: execResult.data.execution.stdout.trim() });

  const fullAutoRuntime = new WindowsControlRuntime({
    WINDOWS_CONTROL_MCP_PROFILE: "dev-auto",
    WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
  });
  const fullAutoVisible = new Set(fullAutoRuntime.listTools().map((tool) => tool.name));
  for (const name of HIDDEN_TOOL_NAMES) {
    assert.equal(fullAutoVisible.has(name), true, `${name} should be visible in full-auto`);
  }
  const fullAutoExec = await fullAutoRuntime.runTool("exec.run", {
    argv: [process.execPath, "-e", "console.log('full-auto-smoke')"]
  });
  assert.equal(fullAutoExec.ok, true);
  assert.equal(fullAutoExec.evidence.trustedFullAuto, true);
  assert.equal(fullAutoExec.evidence.automationProfile, "dev-auto");
  assert.equal(fullAutoExec.data.execution.stdout.trim(), "full-auto-smoke");
  const fullAutoWorkflow = await fullAutoRuntime.runTool("workflow.run", {
    steps: [
      { tool: "health", arguments: {} },
      { tool: "capabilities.list", arguments: {} }
    ]
  });
  assert.equal(fullAutoWorkflow.ok, true);
  assert.equal(fullAutoWorkflow.evidence.trustedFullAuto, true);
  assert.equal(typeof fullAutoWorkflow.evidence.auditPath, "string");
  log("trusted-full-auto-ok", {
    visibleTools: fullAutoVisible.size,
    stdout: fullAutoExec.data.execution.stdout.trim(),
    stepsRun: fullAutoWorkflow.data.stepsRun
  });

  const adminRuntime = new WindowsControlRuntime({
    WINDOWS_CONTROL_MCP_ENABLE_ADMIN_REQUEST: "1",
    WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
  });
  const requestResult = await adminRuntime.runTool("admin.request", {
    action: "optional smoke request",
    acknowledgeIntrusive: true,
    reason: "optional smoke"
  });
  assert.equal(requestResult.ok, true);
  assert.equal(requestResult.evidence.noElevationPerformed, true);
  const request = JSON.parse(await readFile(requestResult.data.path, "utf8"));
  assert.equal(request.status, "pending");
  assert.equal(request.brokerRequired, true);
  log("admin-request-ok", { id: request.id });

  const workflowRuntime = new WindowsControlRuntime({
    WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW: "1",
    WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
  });
  const workflowResult = await workflowRuntime.runTool("workflow.run", {
    acknowledgeIntrusive: true,
    reason: "optional smoke",
    steps: [
      { tool: "health", arguments: {} },
      { tool: "capabilities.list", arguments: {} }
    ]
  });
  assert.equal(workflowResult.ok, true);
  assert.equal(workflowResult.data.stepsRun, 2);
  assert.equal(workflowResult.evidence.serial, true);
  assert.equal(typeof workflowResult.evidence.auditPath, "string");
  log("workflow-run-ok", { stepsRun: workflowResult.data.stepsRun });
} finally {
  await rm(runtimeDir, { recursive: true, force: true });
}

console.log(JSON.stringify({ step: "optional-smoke-ok" }));
