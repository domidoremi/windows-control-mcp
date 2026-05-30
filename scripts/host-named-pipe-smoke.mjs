import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import net from "node:net";
import { join, resolve } from "node:path";

const root = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const dll = process.env.WINDOWS_CONTROL_MCP_HOST_DLL
  || join(root, "host", "WindowsControl.Host", "bin", "Release", "net10.0-windows", "WindowsControl.Host.dll");
const pipeName = `windows-control-mcp-smoke-${process.pid}-${Date.now()}`;
const pipePath = `\\\\.\\pipe\\${pipeName}`;

function log(step, data = {}) {
  console.log(JSON.stringify({ step, ...data }));
}

function delay(ms) {
  return new Promise((resolveDelay) => setTimeout(resolveDelay, ms));
}

async function connectWithRetry(timeoutMs = 5000) {
  const started = Date.now();
  let lastError;
  while (Date.now() - started < timeoutMs) {
    try {
      return await new Promise((resolve, reject) => {
        const socket = net.createConnection(pipePath, () => resolve(socket));
        socket.once("error", reject);
      });
    } catch (error) {
      lastError = error;
      await delay(100);
    }
  }
  throw lastError ?? new Error("Timed out connecting to named pipe.");
}

function createJsonLineClient(socket) {
  let buffer = "";
  const pending = [];
  socket.setEncoding("utf8");
  socket.on("data", (chunk) => {
    buffer += chunk;
    while (buffer.includes("\n")) {
      const index = buffer.indexOf("\n");
      const line = buffer.slice(0, index).trim();
      buffer = buffer.slice(index + 1);
      const next = pending.shift();
      if (next && line) {
        next.resolve(JSON.parse(line));
      }
    }
  });
  socket.on("error", (error) => {
    while (pending.length > 0) {
      pending.shift().reject(error);
    }
  });

  return {
    request(payload) {
      return new Promise((resolve, reject) => {
        pending.push({ resolve, reject });
        socket.write(`${JSON.stringify(payload)}\n`, "utf8", (error) => {
          if (error) {
            reject(error);
          }
        });
      });
    },
    close() {
      socket.end();
    }
  };
}

const child = spawn("dotnet", [dll, "serve-named-pipe", "--name", pipeName], {
  cwd: root,
  windowsHide: true,
  stdio: ["ignore", "pipe", "pipe"]
});
let stderr = "";
child.stderr.on("data", (chunk) => {
  stderr += chunk;
});

let client;
try {
  const socket = await connectWithRetry();
  client = createJsonLineClient(socket);

  const health = await client.request({ command: "health" });
  assert.equal(health.ok, true);
  assert.equal(health.provider, "windows-host");
  assert.equal(health.mode, "named-pipe");
  log("host-named-pipe-health-ok", { pid: health.pid });

  const windows = await client.request({ command: "window.list", args: { limit: 10 } });
  assert.equal(windows.ok, true);
  assert.equal(Array.isArray(windows.windows), true);
  log("host-named-pipe-window-list-ok", { count: windows.count });

  const clipboard = await client.request({ command: "clipboard.get", args: { maxChars: 128 } });
  assert.equal(clipboard.ok, true);
  assert.equal(clipboard.clipboard.type, "text");
  assert.equal("text" in clipboard.clipboard, false);
  log("host-named-pipe-clipboard-metadata-ok", { length: clipboard.clipboard.length });

  const clipboardText = await client.request({ command: "clipboard.get", args: { maxChars: 1, includeText: true } });
  assert.equal(clipboardText.ok, true);
  assert.equal("text" in clipboardText.clipboard, true);
  log("host-named-pipe-clipboard-text-opt-in-ok", { length: clipboardText.clipboard.length });

  const shutdown = await client.request({ command: "shutdown" });
  assert.equal(shutdown.ok, true);
  assert.equal(shutdown.shutdown, true);
  client.close();

  const [code] = await once(child, "exit");
  assert.equal(code, 0, stderr);
  log("host-named-pipe-smoke-ok");
} catch (error) {
  client?.close();
  if (!child.killed) {
    child.kill();
  }
  throw error;
}
