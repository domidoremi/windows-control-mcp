import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { createServer } from "node:http";

import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";

function encodeFrame(text) {
  const payload = Buffer.from(text, "utf8");
  if (payload.length < 126) {
    return Buffer.concat([Buffer.from([0x81, payload.length]), payload]);
  }
  if (payload.length <= 0xffff) {
    const header = Buffer.alloc(4);
    header[0] = 0x81;
    header[1] = 126;
    header.writeUInt16BE(payload.length, 2);
    return Buffer.concat([header, payload]);
  }
  throw new Error("Mock CDP response is unexpectedly large.");
}

function decodeFrame(buffer) {
  const opcode = buffer[0] & 0x0f;
  const masked = (buffer[1] & 0x80) !== 0;
  let length = buffer[1] & 0x7f;
  let offset = 2;
  if (length === 126) {
    length = buffer.readUInt16BE(offset);
    offset += 2;
  }
  if (length === 127) {
    throw new Error("Mock CDP server does not support 64-bit websocket frames.");
  }
  let payload = buffer.subarray(offset, offset + length);
  if (masked) {
    const mask = buffer.subarray(offset, offset + 4);
    offset += 4;
    payload = buffer.subarray(offset, offset + length);
    payload = Buffer.from(payload.map((byte, index) => byte ^ mask[index % 4]));
  }
  return {
    opcode,
    text: payload.toString("utf8")
  };
}

async function startMockCdp() {
  const sockets = new Set();
  let pages = [
    {
      id: "page-1",
      type: "page",
      title: "Mock Page",
      url: "https://example.test/",
      webSocketDebuggerUrl: ""
    }
  ];
  const server = createServer((request, response) => {
    const port = server.address().port;
    pages = pages.map((page) => ({
      ...page,
      webSocketDebuggerUrl: page.webSocketDebuggerUrl || `ws://127.0.0.1:${port}/devtools/page/${page.id}`
    }));
    if (request.url === "/json/version") {
      response.writeHead(200, { "content-type": "application/json" });
      response.end(JSON.stringify({ Browser: "MockChrome/1.0", "Protocol-Version": "1.3" }));
      return;
    }
    if (request.url === "/json/list") {
      response.writeHead(200, { "content-type": "application/json" });
      response.end(JSON.stringify(pages));
      return;
    }
    response.writeHead(404);
    response.end();
  });

  server.on("upgrade", (request, socket) => {
    sockets.add(socket);
    socket.on("close", () => sockets.delete(socket));
    socket.on("error", () => sockets.delete(socket));
    const key = request.headers["sec-websocket-key"];
    const accept = createHash("sha1")
      .update(`${key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`)
      .digest("base64");
    socket.write([
      "HTTP/1.1 101 Switching Protocols",
      "Upgrade: websocket",
      "Connection: Upgrade",
      `Sec-WebSocket-Accept: ${accept}`,
      "",
      ""
    ].join("\r\n"));

    socket.on("data", (chunk) => {
      const frame = decodeFrame(chunk);
      if (frame.opcode === 8) {
        socket.end(Buffer.from([0x88, 0x00]));
        return;
      }
      if (frame.opcode !== 1 || frame.text.length === 0) {
        return;
      }
      const message = JSON.parse(frame.text);
      if (message.method === "Page.captureScreenshot") {
        const response = {
          id: message.id,
          result: {
            data: Buffer.from("mock-png").toString("base64")
          }
        };
        socket.write(encodeFrame(JSON.stringify(response)));
        return;
      }
      const expression = String(message.params?.expression ?? "");
      const value = expression.includes("action: \"click\"")
        ? {
            ok: true,
            action: "click",
            bounds: { left: 10, top: 20, width: 80, height: 24 }
          }
        : expression.includes("action: \"scroll\"")
          ? {
              ok: true,
              action: "scroll",
              direction: "down",
              amount: 2,
              bounds: { left: 10, top: 20, width: 80, height: 24 }
            }
          : {
              found: true,
              tagName: "BUTTON",
              id: "save",
              role: "button",
              name: "Save",
              bounds: { left: 10, top: 20, width: 80, height: 24 },
              href: null
            };
      const response = {
        id: message.id,
        result: {
          result: {
            value
          }
        }
      };
      socket.write(encodeFrame(JSON.stringify(response)));
    });
  });

  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  server.setPages = (nextPages) => {
    const port = server.address().port;
    pages = nextPages.map((page) => ({
      type: "page",
      title: "Mock Page",
      url: "https://example.test/",
      ...page,
      webSocketDebuggerUrl: page.webSocketDebuggerUrl || `ws://127.0.0.1:${port}/devtools/page/${page.id}`
    }));
  };
  server.closeActiveSockets = () => {
    for (const socket of sockets) {
      try {
        socket.destroy();
      } catch {
        // ignore best-effort cleanup in smoke test
      }
    }
    sockets.clear();
  };
  return server;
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

const server = await startMockCdp();
const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-dom-provider-"));
try {
  const port = server.address().port;
  await withClient("windows-control-mcp-dom-provider", {
    WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir,
    WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER: "1",
    WINDOWS_CONTROL_MCP_CDP_ENDPOINT: `http://127.0.0.1:${port}`
  }, async (client) => {
    const provider = await client.callTool({
      name: "provider.health",
      arguments: { providers: ["dom"], evidenceLevel: "debug" }
    });
    assert.equal(provider.isError, false);
    const providerPayload = parsePayload(provider, "provider.health dom");
    assert.equal(providerPayload.data.providers[0].status, "available");
    console.log(JSON.stringify({ step: "dom-health-ok", pageCount: providerPayload.data.providers[0].evidence.pageCount }));

    const found = await client.callTool({
      name: "dom.find",
      arguments: { selector: "#save", text: "Save", evidenceLevel: "debug" }
    });
    assert.equal(found.isError, false);
    const foundPayload = parsePayload(found, "dom.find");
    assert.equal(foundPayload.data.target.route, "dom");
    assert.equal(foundPayload.data.target.bounds.width, 80);
    console.log(JSON.stringify({ step: "dom-find-ok", targetId: foundPayload.data.target.targetId }));

    const resolved = await client.callTool({
      name: "target.resolve",
      arguments: {
        kind: "dom",
        query: { selector: "#save", text: "Save" },
        evidenceLevel: "debug"
      }
    });
    assert.equal(resolved.isError, false);
    const resolvedPayload = parsePayload(resolved, "target.resolve dom");
    assert.equal(resolvedPayload.data.route, "dom");
    assert.equal(resolvedPayload.data.actionEligible, true);
    console.log(JSON.stringify({ step: "dom-resolve-ok", targetId: resolvedPayload.data.targetId }));

    const clicked = await client.callTool({
      name: "action.click",
      arguments: { targetId: resolvedPayload.data.targetId, evidenceLevel: "debug" }
    });
    assert.equal(clicked.isError, false);
    const clickedPayload = parsePayload(clicked, "action.click dom");
    assert.equal(clickedPayload.data.route, "dom");
    assert.equal(clickedPayload.data.action.action, "click");
    assert.equal(clickedPayload.evidence.pointerMoved, false);
    console.log(JSON.stringify({ step: "dom-click-ok", targetId: clickedPayload.data.targetId }));

    const scrolled = await client.callTool({
      name: "action.scroll",
      arguments: {
        targetId: resolvedPayload.data.targetId,
        direction: "down",
        amount: 2,
        evidenceLevel: "debug"
      }
    });
    assert.equal(scrolled.isError, false);
    const scrolledPayload = parsePayload(scrolled, "action.scroll dom");
    assert.equal(scrolledPayload.data.route, "dom");
    assert.equal(scrolledPayload.data.action.action, "scroll");
    assert.equal(scrolledPayload.evidence.pointerMoved, false);
    console.log(JSON.stringify({ step: "dom-scroll-ok", targetId: scrolledPayload.data.targetId }));

    const captured = await client.callTool({
      name: "screenshot.capture",
      arguments: { targetId: resolvedPayload.data.targetId, evidenceLevel: "debug" }
    });
    assert.equal(captured.isError, false);
    const capturedPayload = parsePayload(captured, "screenshot.capture dom");
    assert.equal(capturedPayload.data.captureMethod, "cdp-page-capture");
    assert.equal(capturedPayload.data.captureReliable, true);
    assert.equal(capturedPayload.data.fallbackRequired, false);
    console.log(JSON.stringify({ step: "dom-capture-ok", bytes: capturedPayload.data.bytes }));

    server.setPages([
      { id: "page-1", title: "Mock Page", url: "https://example.test/" },
      { id: "page-2", title: "Other Page", url: "https://example.test/other" }
    ]);
    const ambiguous = await client.callTool({
      name: "dom.find",
      arguments: { selector: "#save", text: "Save", evidenceLevel: "debug" }
    });
    assert.equal(ambiguous.isError, true);
    const ambiguousPayload = parsePayload(ambiguous, "dom.find ambiguous");
    assert.equal(ambiguousPayload.error.code, "validation_failed");
    console.log(JSON.stringify({ step: "dom-ambiguous-page-block-ok", pageCount: ambiguousPayload.evidence.pageCount }));

    const constrained = await client.callTool({
      name: "dom.find",
      arguments: { selector: "#save", text: "Save", pageId: "page-1", evidenceLevel: "debug" }
    });
    assert.equal(constrained.isError, false);
    const constrainedPayload = parsePayload(constrained, "dom.find constrained");
    assert.equal(constrainedPayload.data.target.page.id, "page-1");
    console.log(JSON.stringify({ step: "dom-page-constraint-ok", targetId: constrainedPayload.data.target.targetId }));

    server.setPages([
      { id: "page-2", title: "Other Page", url: "https://example.test/other" }
    ]);
    await new Promise((resolveWait) => setTimeout(resolveWait, 1050));
    const staleCapture = await client.callTool({
      name: "screenshot.capture",
      arguments: { targetId: constrainedPayload.data.target.targetId, evidenceLevel: "debug" }
    });
    assert.equal(staleCapture.isError, true);
    const staleCapturePayload = parsePayload(staleCapture, "screenshot.capture stale dom");
    assert.equal(staleCapturePayload.error.code, "stale_target");
    assert.equal(staleCapturePayload.evidence.captureReliable, false);
    console.log(JSON.stringify({ step: "dom-stale-page-block-ok", code: staleCapturePayload.error.code }));

    console.log(JSON.stringify({ step: "dom-provider-smoke-ok" }));
  });
} finally {
  server.closeActiveSockets?.();
  await new Promise((resolve) => server.close(resolve));
  await rm(runtimeDir, { recursive: true, force: true });
}
