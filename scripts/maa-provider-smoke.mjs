import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";

function log(step, data = {}) {
  console.log(JSON.stringify({ step, ...data }));
}

const root = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const nativeLauncher = resolve(root, "scripts", "windows-control-mcp-native.cmd");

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

const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-maa-provider-"));
try {
  await withClient("windows-control-mcp-maa-provider", {
    WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir,
    WINDOWS_CONTROL_MCP_MAA_MOCK: "1",
    WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION: "1",
    WINDOWS_CONTROL_MCP_ENABLE_MAA_PIPELINE: "1"
  }, async (client) => {
    const health = await client.callTool({
      name: "provider.health",
      arguments: { providers: ["maa"], evidenceLevel: "debug" }
    });
    assert.equal(health.isError, false);
    const healthPayload = parsePayload(health, "provider.health maa");
    assert.equal(healthPayload.data.providers[0].provider, "maa");
    assert.equal(healthPayload.data.providers[0].status, "available");
    assert.equal(healthPayload.data.providers[0].evidence.mode, "mock");
    log("maa-health-ok", { mode: healthPayload.data.providers[0].evidence.mode });

    const text = await client.callTool({
      name: "target.resolve",
      arguments: {
        kind: "text",
        query: {
          text: "Start",
          bounds: { left: 10, top: 20, width: 140, height: 48 },
          windowHandleHash: "mock-window"
        },
        evidenceLevel: "debug"
      }
    });
    assert.equal(text.isError, false, JSON.stringify(text.content?.[0]?.text ?? ""));
    const textPayload = parsePayload(text, "target.resolve text");
    assert.equal(textPayload.data.route, "maa-ocr");
    assert.equal(textPayload.data.actionEligible, true);
    assert.equal(textPayload.data.targetWindowEvidence.captureReliable, false);
    assert.equal(textPayload.data.maa.captureReliable, false);
    log("maa-ocr-resolve-ok", { targetId: textPayload.data.targetId });

    const image = await client.callTool({
      name: "target.resolve",
      arguments: {
        kind: "image",
        query: {
          templateRef: "mock-template",
          bounds: { left: 30, top: 40, width: 160, height: 60 },
          windowHandleHash: "mock-window"
        },
        evidenceLevel: "debug"
      }
    });
    assert.equal(image.isError, false, JSON.stringify(image.content?.[0]?.text ?? ""));
    const imagePayload = parsePayload(image, "target.resolve image");
    assert.equal(imagePayload.data.route, "maa-template");
    assert.equal(imagePayload.data.actionEligible, true);
    assert.equal(imagePayload.data.targetWindowEvidence.captureReliable, false);
    assert.equal(imagePayload.data.maa.captureReliable, false);
    log("maa-template-resolve-ok", { targetId: imagePayload.data.targetId });

    const click = await client.callTool({
      name: "action.click",
      arguments: { targetId: textPayload.data.targetId, evidenceLevel: "debug" }
    });
    assert.equal(click.isError, false, JSON.stringify(click.content?.[0]?.text ?? ""));
    const clickPayload = parsePayload(click, "action.click maa");
    assert.equal(clickPayload.data.route, "maa");
    assert.equal(clickPayload.evidence.pointerMoved, false);
    assert.equal(clickPayload.evidence.foregroundChanged, false);
    log("maa-click-ok", { targetId: clickPayload.data.targetId, mode: clickPayload.evidence.mode });

    const scroll = await client.callTool({
      name: "action.scroll",
      arguments: {
        targetId: imagePayload.data.targetId,
        direction: "down",
        amount: 2,
        evidenceLevel: "debug"
      }
    });
    assert.equal(scroll.isError, false, JSON.stringify(scroll.content?.[0]?.text ?? ""));
    const scrollPayload = parsePayload(scroll, "action.scroll maa");
    assert.equal(scrollPayload.data.route, "maa");
    assert.equal(scrollPayload.evidence.pointerMoved, false);
    assert.equal(scrollPayload.evidence.foregroundChanged, false);
    log("maa-scroll-ok", { targetId: scrollPayload.data.targetId, mode: scrollPayload.evidence.mode });

    const dryRun = await client.callTool({
      name: "maa.run",
      arguments: {
        pipeline: {
          tasks: [
            { action: "Click", target: "Start" },
            { action: "Wait", ms: 100 }
          ]
        },
        acknowledgeIntrusive: true,
        expectedImpact: ["maaPipelineTask"],
        reason: "maa provider smoke",
        evidenceLevel: "debug"
      }
    });
    assert.equal(dryRun.isError, false, JSON.stringify(dryRun.content?.[0]?.text ?? ""));
    const dryRunPayload = parsePayload(dryRun, "maa.run dryRun");
    assert.equal(dryRunPayload.data.pipeline.dryRun, true);
    assert.equal(dryRunPayload.evidence.blockedActions.length, 0);
    log("maa-pipeline-dry-run-ok", { actionCount: dryRunPayload.evidence.actionCount });

    const blocked = await client.callTool({
      name: "maa.run",
      arguments: {
        pipeline: {
          tasks: [
            { action: "Command", command: "whoami" }
          ]
        },
        acknowledgeIntrusive: true,
        expectedImpact: ["maaPipelineTask"],
        reason: "maa provider smoke",
        evidenceLevel: "debug"
      }
    });
    assert.equal(blocked.isError, true);
    const blockedPayload = parsePayload(blocked, "maa.run blocked");
    assert.equal(blockedPayload.error.code, "validation_failed");
    assert.equal(blockedPayload.evidence.blockedActions.length, 1);
    log("maa-pipeline-risk-block-ok", { blockedActions: blockedPayload.evidence.blockedActions.length });

    log("maa-provider-smoke-ok");
  });
} finally {
  await rm(runtimeDir, { recursive: true, force: true });
}
