import assert from "node:assert/strict";

import { WindowsControlRuntime } from "../packages/core/dist/src/index.js";

function log(step, data = {}) {
  console.log(JSON.stringify({ step, ...data }));
}

const runtime = new WindowsControlRuntime({
  WINDOWS_CONTROL_MCP_MAA_MOCK: "1",
  WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION: "1",
  WINDOWS_CONTROL_MCP_ENABLE_MAA_PIPELINE: "1"
});

try {
  const health = await runtime.runTool("provider.health", { providers: ["maa"] });
  assert.equal(health.ok, true);
  assert.equal(health.data.providers[0].provider, "maa");
  assert.equal(health.data.providers[0].status, "available");
  assert.equal(health.data.providers[0].evidence.mode, "mock");
  log("maa-health-ok", { mode: health.data.providers[0].evidence.mode });

  const text = await runtime.runTool("target.resolve", {
    kind: "text",
    query: {
      text: "Start",
      bounds: { left: 10, top: 20, width: 140, height: 48 },
      windowHandleHash: "mock-window"
    }
  });
  assert.equal(text.ok, true, JSON.stringify(text.error ?? text.evidence));
  assert.equal(text.data.route, "maa-ocr");
  assert.equal(text.data.actionEligible, true);
  assert.equal(text.data.targetWindowEvidence.captureReliable, false);
  assert.equal(text.data.maa.captureReliable, false);
  log("maa-ocr-resolve-ok", { targetId: text.data.targetId });

  const image = await runtime.runTool("target.resolve", {
    kind: "image",
    query: {
      templateRef: "mock-template",
      bounds: { left: 30, top: 40, width: 160, height: 60 },
      windowHandleHash: "mock-window"
    }
  });
  assert.equal(image.ok, true, JSON.stringify(image.error ?? image.evidence));
  assert.equal(image.data.route, "maa-template");
  assert.equal(image.data.actionEligible, true);
  assert.equal(image.data.targetWindowEvidence.captureReliable, false);
  assert.equal(image.data.maa.captureReliable, false);
  log("maa-template-resolve-ok", { targetId: image.data.targetId });

  const click = await runtime.runTool("action.click", { targetId: text.data.targetId });
  assert.equal(click.ok, true, JSON.stringify(click.error ?? click.evidence));
  assert.equal(click.data.route, "maa");
  assert.equal(click.evidence.pointerMoved, false);
  assert.equal(click.evidence.foregroundChanged, false);
  log("maa-click-ok", { targetId: click.data.targetId, mode: click.evidence.mode });

  const scroll = await runtime.runTool("action.scroll", {
    targetId: image.data.targetId,
    direction: "down",
    amount: 2
  });
  assert.equal(scroll.ok, true, JSON.stringify(scroll.error ?? scroll.evidence));
  assert.equal(scroll.data.route, "maa");
  assert.equal(scroll.evidence.pointerMoved, false);
  assert.equal(scroll.evidence.foregroundChanged, false);
  log("maa-scroll-ok", { targetId: scroll.data.targetId, mode: scroll.evidence.mode });

  const dryRun = await runtime.runTool("maa.run", {
    pipeline: {
      tasks: [
        { action: "Click", target: "Start" },
        { action: "Wait", ms: 100 }
      ]
    },
    acknowledgeIntrusive: true,
    expectedImpact: ["maaPipelineTask"],
    reason: "maa provider smoke"
  });
  assert.equal(dryRun.ok, true, JSON.stringify(dryRun.error ?? dryRun.evidence));
  assert.equal(dryRun.data.pipeline.dryRun, true);
  assert.equal(dryRun.evidence.blockedActions.length, 0);
  log("maa-pipeline-dry-run-ok", { actionCount: dryRun.evidence.actionCount });

  const blocked = await runtime.runTool("maa.run", {
    pipeline: {
      tasks: [
        { action: "Command", command: "whoami" }
      ]
    },
    acknowledgeIntrusive: true,
    expectedImpact: ["maaPipelineTask"],
    reason: "maa provider smoke"
  });
  assert.equal(blocked.ok, false);
  assert.equal(blocked.error.code, "validation_failed");
  assert.equal(blocked.evidence.blockedActions.length, 1);
  log("maa-pipeline-risk-block-ok", { blockedActions: blocked.evidence.blockedActions.length });

  log("maa-provider-smoke-ok");
} finally {
  await runtime.dispose();
}
