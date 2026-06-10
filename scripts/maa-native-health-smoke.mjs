import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";

const root = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const nativeRoot = resolve(root, "native/go");
const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-maa-native-health-"));

function createTransport() {
  return new StdioClientTransport({
    command: "go",
    args: ["run", "./cmd/windows-control-mcp-native"],
    cwd: nativeRoot,
    env: { ...process.env, WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir }
  });
}

function parsePayload(result, label) {
  const text = result.content?.find((item) => item.type === "text")?.text;
  assert.equal(typeof text, "string", `${label} text content`);
  return JSON.parse(text);
}

const client = new Client({ name: "windows-control-mcp-maa-native-health-smoke", version: "0.1.0" });
await client.connect(createTransport());

try {
  const health = await client.callTool({ name: "provider.health", arguments: { providers: ["maa"], evidenceLevel: "debug" } });
  assert.equal(health.isError, false, "provider.health maa isError");
  const payload = parsePayload(health, "provider.health maa");
  assert.equal(payload.ok, true, JSON.stringify(payload.error ?? payload.evidence));
  const maa = payload.data.providers[0];
  assert.equal(maa.provider, "maa");
  assert.equal(maa.status, "available", JSON.stringify(maa));
  assert.equal(maa.evidence.mode, "native");
  assert.equal(maa.evidence.binding, "go-win32");
  assert.equal(maa.evidence.nativeLoaded, true);
  assert.equal(maa.evidence.hasWin32Provider, true);
  assert.equal(maa.evidence.hasWin32Controller, true);
  assert.equal(maa.evidence.hasTasker, false);
  assert.equal(maa.evidence.hasResource, false);
  assert.equal(maa.evidence.win32ScreencapMethods.background, "PrintWindow");
  assert.equal(maa.evidence.win32InputMethods.postMessage, "PostMessageW");
  console.log(JSON.stringify({
    step: "maa-native-health-ok",
    binding: maa.evidence.binding,
    background: maa.evidence.win32ScreencapMethods.background,
    postMessage: maa.evidence.win32InputMethods.postMessage
  }));
} finally {
  await client.close();
  await rm(runtimeDir, { recursive: true, force: true });
}
