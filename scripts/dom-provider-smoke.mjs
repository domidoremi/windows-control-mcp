import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { createServer } from "node:http";

import { WindowsControlRuntime } from "../packages/core/dist/src/index.js";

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
  return server;
}

const server = await startMockCdp();
try {
  const port = server.address().port;
  const runtime = new WindowsControlRuntime({
    WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER: "1",
    WINDOWS_CONTROL_MCP_CDP_ENDPOINT: `http://127.0.0.1:${port}`
  });

  const provider = await runtime.runTool("provider.health", { providers: ["dom"] });
  assert.equal(provider.ok, true);
  assert.equal(provider.data.providers[0].status, "available");
  console.log(JSON.stringify({ step: "dom-health-ok", pageCount: provider.data.providers[0].evidence.pageCount }));

  const found = await runtime.runTool("dom.find", { selector: "#save", text: "Save" });
  assert.equal(found.ok, true);
  assert.equal(found.data.target.route, "dom");
  assert.equal(found.data.target.bounds.width, 80);
  console.log(JSON.stringify({ step: "dom-find-ok", targetId: found.data.target.targetId }));

  const resolved = await runtime.runTool("target.resolve", {
    kind: "dom",
    query: { selector: "#save", text: "Save" }
  });
  assert.equal(resolved.ok, true);
  assert.equal(resolved.data.route, "dom");
  assert.equal(resolved.data.actionEligible, true);
  console.log(JSON.stringify({ step: "dom-resolve-ok", targetId: resolved.data.targetId }));

  const clicked = await runtime.runTool("action.click", { targetId: resolved.data.targetId });
  assert.equal(clicked.ok, true);
  assert.equal(clicked.data.route, "dom");
  assert.equal(clicked.data.action.action, "click");
  assert.equal(clicked.evidence.pointerMoved, false);
  console.log(JSON.stringify({ step: "dom-click-ok", targetId: clicked.data.targetId }));

  const scrolled = await runtime.runTool("action.scroll", {
    targetId: resolved.data.targetId,
    direction: "down",
    amount: 2
  });
  assert.equal(scrolled.ok, true);
  assert.equal(scrolled.data.route, "dom");
  assert.equal(scrolled.data.action.action, "scroll");
  assert.equal(scrolled.evidence.pointerMoved, false);
  console.log(JSON.stringify({ step: "dom-scroll-ok", targetId: scrolled.data.targetId }));

  const captured = await runtime.runTool("screenshot.capture", { targetId: resolved.data.targetId });
  assert.equal(captured.ok, true);
  assert.equal(captured.data.captureMethod, "cdp-page-capture");
  assert.equal(captured.data.captureReliable, true);
  assert.equal(captured.data.fallbackRequired, false);
  console.log(JSON.stringify({ step: "dom-capture-ok", bytes: captured.data.bytes }));

  server.setPages([
    { id: "page-1", title: "Mock Page", url: "https://example.test/" },
    { id: "page-2", title: "Other Page", url: "https://example.test/other" }
  ]);
  const ambiguous = await runtime.runTool("dom.find", { selector: "#save", text: "Save" });
  assert.equal(ambiguous.ok, false);
  assert.equal(ambiguous.error.code, "validation_failed");
  console.log(JSON.stringify({ step: "dom-ambiguous-page-block-ok", pageCount: ambiguous.evidence.pageCount }));

  const constrained = await runtime.runTool("dom.find", { selector: "#save", text: "Save", pageId: "page-1" });
  assert.equal(constrained.ok, true);
  assert.equal(constrained.data.target.page.id, "page-1");
  console.log(JSON.stringify({ step: "dom-page-constraint-ok", targetId: constrained.data.target.targetId }));

  server.setPages([
    { id: "page-2", title: "Other Page", url: "https://example.test/other" }
  ]);
  await new Promise((resolve) => setTimeout(resolve, 1050));
  const staleCapture = await runtime.runTool("screenshot.capture", { targetId: constrained.data.target.targetId });
  assert.equal(staleCapture.ok, false);
  assert.equal(staleCapture.error.code, "stale_target");
  assert.equal(staleCapture.evidence.captureReliable, false);
  console.log(JSON.stringify({ step: "dom-stale-page-block-ok", code: staleCapture.error.code }));

  console.log(JSON.stringify({ step: "dom-provider-smoke-ok" }));
} finally {
  await new Promise((resolve) => server.close(resolve));
}
