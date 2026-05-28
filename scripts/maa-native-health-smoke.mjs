import assert from "node:assert/strict";

import { WindowsControlRuntime } from "../packages/core/dist/src/index.js";

const runtime = new WindowsControlRuntime({});

try {
  const health = await runtime.runTool("provider.health", { providers: ["maa"] });
  assert.equal(health.ok, true, JSON.stringify(health.error ?? health.evidence));
  const maa = health.data.providers[0];
  assert.equal(maa.provider, "maa");
  assert.equal(maa.status, "available", JSON.stringify(maa));
  assert.equal(maa.evidence.mode, "native");
  assert.equal(maa.evidence.nativeLoaded, true);
  assert.equal(maa.evidence.hasWin32Controller, true);
  assert.equal(maa.evidence.hasTasker, true);
  assert.equal(maa.evidence.hasResource, true);
  assert.notEqual(maa.evidence.win32ScreencapMethods.background, null);
  assert.notEqual(maa.evidence.win32InputMethods.postMessage, null);
  console.log(JSON.stringify({
    step: "maa-native-health-ok",
    version: maa.evidence.version,
    background: maa.evidence.win32ScreencapMethods.background,
    postMessage: maa.evidence.win32InputMethods.postMessage
  }));
} finally {
  await runtime.dispose();
}
