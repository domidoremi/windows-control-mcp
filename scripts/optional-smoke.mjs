import assert from "node:assert/strict";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";

import { loadGoContract } from "./go-contract.mjs";

function log(step, data = {}) {
  console.log(JSON.stringify({ step, ...data }));
}

const root = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const nativeLauncher = resolve(root, "scripts", "windows-control-mcp-native.cmd");
const { hiddenToolNames: HIDDEN_TOOL_NAMES } = await loadGoContract();

function createTransport(env) {
  return new StdioClientTransport({
    command: nativeLauncher,
    args: [],
    cwd: root,
    env: {
      ...process.env,
      ...env
    }
  });
}

async function withClient(name, env, fn) {
  const transport = createTransport(env);
  const client = new Client({ name, version: "0.1.0" });
  await client.connect(transport);
  try {
    return await fn(client);
  } finally {
    await client.close();
  }
}

function parsePayload(result, label) {
  const first = Array.isArray(result.content) ? result.content[0] : null;
  assert.equal(first?.type, "text", `${label} content type`);
  const payload = JSON.parse(first?.text ?? "{}");
  assert.deepEqual(result.structuredContent, payload, `${label} structuredContent parity`);
  return payload;
}

await withClient("windows-control-mcp-optional-hidden", {}, async (client) => {
  for (const name of HIDDEN_TOOL_NAMES) {
    const result = await client.callTool({ name, arguments: {} });
    assert.equal(result.isError, true, `${name} should fail when hidden`);
    const payload = parsePayload(result, `${name} hidden`);
    assert.equal(payload.error?.code, "capability_disabled", `${name} should be capability_disabled`);
  }
});
log("hidden-capabilities-ok", { count: HIDDEN_TOOL_NAMES.length });

const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-optional-"));
try {
  await withClient("windows-control-mcp-optional-exec", {
    WINDOWS_CONTROL_MCP_ENABLE_EXEC: "1",
    WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
  }, async (client) => {
    const execMissingAck = await client.callTool({
      name: "exec.run",
      arguments: {
        argv: [process.execPath, "-e", "console.log('nope')"],
        reason: "optional smoke"
      }
    });
    assert.equal(execMissingAck.isError, true);
    const execMissingAckPayload = parsePayload(execMissingAck, "exec.run missing ack");
    assert.equal(execMissingAckPayload.error?.code, "intrusive_ack_required");

    const execResult = await client.callTool({
      name: "exec.run",
      arguments: {
        argv: [process.execPath, "-e", "console.log('optional-smoke')"],
        acknowledgeIntrusive: true,
        reason: "optional smoke",
        evidenceLevel: "debug"
      }
    });
    assert.equal(execResult.isError, false);
    const execPayload = parsePayload(execResult, "exec.run");
    assert.equal(execPayload.evidence.argvOnly, true);
    assert.equal(typeof execPayload.evidence.auditPath, "string");
    assert.equal(execPayload.data.execution.shell, false);
    assert.equal(execPayload.data.execution.stdout.trim(), "optional-smoke");
    log("exec-run-ok", { stdout: execPayload.data.execution.stdout.trim() });
  });

  await withClient("windows-control-mcp-optional-full-auto", {
    WINDOWS_CONTROL_MCP_PROFILE: "dev-auto",
    WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
  }, async (client) => {
    const toolsResult = await client.listTools();
    const fullAutoVisible = new Set(toolsResult.tools.map((tool) => tool.name));
    for (const name of HIDDEN_TOOL_NAMES) {
      assert.equal(fullAutoVisible.has(name), true, `${name} should be visible in full-auto`);
    }
    const fullAutoExec = await client.callTool({
      name: "exec.run",
      arguments: {
        argv: [process.execPath, "-e", "console.log('full-auto-smoke')"],
        evidenceLevel: "debug"
      }
    });
    assert.equal(fullAutoExec.isError, false);
    const fullAutoExecPayload = parsePayload(fullAutoExec, "full-auto exec.run");
    assert.equal(fullAutoExecPayload.evidence.trustedFullAuto, true);
    assert.equal(fullAutoExecPayload.evidence.automationProfile, "dev-auto");
    assert.equal(fullAutoExecPayload.data.execution.stdout.trim(), "full-auto-smoke");

    const fullAutoWorkflow = await client.callTool({
      name: "workflow.run",
      arguments: {
        steps: [
          { tool: "health", arguments: {} },
          { tool: "capabilities.list", arguments: {} }
        ],
        evidenceLevel: "debug"
      }
    });
    assert.equal(fullAutoWorkflow.isError, false);
    const fullAutoWorkflowPayload = parsePayload(fullAutoWorkflow, "full-auto workflow.run");
    assert.equal(fullAutoWorkflowPayload.evidence.trustedFullAuto, true);
    assert.equal(typeof fullAutoWorkflowPayload.evidence.auditPath, "string");
    log("trusted-full-auto-ok", {
      visibleTools: fullAutoVisible.size,
      stdout: fullAutoExecPayload.data.execution.stdout.trim(),
      stepsRun: fullAutoWorkflowPayload.data.stepsRun
    });
  });

  await withClient("windows-control-mcp-optional-admin", {
    WINDOWS_CONTROL_MCP_ENABLE_ADMIN_REQUEST: "1",
    WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
  }, async (client) => {
    const requestResult = await client.callTool({
      name: "admin.request",
      arguments: {
        action: "optional smoke request",
        acknowledgeIntrusive: true,
        reason: "optional smoke",
        evidenceLevel: "debug"
      }
    });
    assert.equal(requestResult.isError, false);
    const requestPayload = parsePayload(requestResult, "admin.request");
    assert.equal(requestPayload.evidence.noElevationPerformed, true);
    const request = JSON.parse(await readFile(requestPayload.data.path, "utf8"));
    assert.equal(request.status, "pending");
    assert.equal(request.brokerRequired, true);
    log("admin-request-ok", { id: request.id });
  });

  await withClient("windows-control-mcp-optional-workflow", {
    WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW: "1",
    WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
  }, async (client) => {
    const workflowResult = await client.callTool({
      name: "workflow.run",
      arguments: {
        acknowledgeIntrusive: true,
        reason: "optional smoke",
        steps: [
          { tool: "health", arguments: {} },
          { tool: "capabilities.list", arguments: {} }
        ],
        evidenceLevel: "debug"
      }
    });
    assert.equal(workflowResult.isError, false);
    const workflowPayload = parsePayload(workflowResult, "workflow.run");
    assert.equal(workflowPayload.data.stepsRun, 2);
    assert.equal(workflowPayload.evidence.serial, true);
    assert.equal(typeof workflowPayload.evidence.auditPath, "string");
    log("workflow-run-ok", { stepsRun: workflowPayload.data.stepsRun });
  });
} finally {
  await rm(runtimeDir, { recursive: true, force: true });
}

console.log(JSON.stringify({ step: "optional-smoke-ok" }));
