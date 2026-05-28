import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import { randomBytes } from "node:crypto";
import { pathToFileURL } from "node:url";

import { WindowsControlRuntime } from "@windows-control-mcp/core";

import { clearInfo, writeInfo } from "./runtime-files.js";

const DEFAULT_PORT = 43127;

function readBody(request: IncomingMessage): Promise<unknown> {
  return new Promise((resolve, reject) => {
    const chunks: Buffer[] = [];
    request.on("data", (chunk) => chunks.push(Buffer.from(chunk)));
    request.on("error", reject);
    request.on("end", () => {
      const text = Buffer.concat(chunks).toString("utf8").trim();
      if (!text) {
        resolve({});
        return;
      }
      try {
        resolve(JSON.parse(text));
      } catch (error) {
        reject(error);
      }
    });
  });
}

function send(response: ServerResponse, statusCode: number, body: unknown): void {
  response.writeHead(statusCode, {
    "content-type": "application/json; charset=utf-8",
    "cache-control": "no-store"
  });
  response.end(JSON.stringify(body));
}

function authorize(request: IncomingMessage, token: string): boolean {
  const header = request.headers.authorization ?? "";
  return header === `Bearer ${token}`;
}

export async function runAgent(): Promise<void> {
  const port = Number(process.env.WINDOWS_CONTROL_MCP_AGENT_PORT ?? DEFAULT_PORT);
  const token = process.env.WINDOWS_CONTROL_MCP_AGENT_TOKEN ?? randomBytes(24).toString("hex");
  const runtime = new WindowsControlRuntime(process.env);

  const server = createServer(async (request, response) => {
    if (request.url === "/health" && request.method === "GET") {
      send(response, 200, {
        ok: true,
        pid: process.pid,
        port,
        startedAt: startedAt.toISOString(),
        agentAutoStart: false
      });
      return;
    }

    if (!authorize(request, token)) {
      send(response, 401, { ok: false, error: "unauthorized" });
      return;
    }

    if (request.url === "/tools" && request.method === "GET") {
      send(response, 200, { tools: runtime.listTools().map((tool) => tool.name) });
      return;
    }

    if (request.url === "/call" && request.method === "POST") {
      const body = await readBody(request) as { name?: string; arguments?: unknown };
      if (!body.name) {
        send(response, 400, { ok: false, error: "name is required" });
        return;
      }
      send(response, 200, await runtime.runTool(body.name, body.arguments ?? {}));
      return;
    }

    send(response, 404, { ok: false, error: "not_found" });
  });

  const startedAt = new Date();
  await new Promise<void>((resolve, reject) => {
    server.once("error", reject);
    server.listen(port, "127.0.0.1", () => {
      server.off("error", reject);
      writeInfo({
        pid: process.pid,
        port,
        token,
        startedAt: startedAt.toISOString()
      });
      resolve();
    });
  });

  const cleanup = () => {
    clearInfo();
    server.close();
  };
  process.once("SIGINT", () => {
    cleanup();
    process.exit(0);
  });
  process.once("SIGTERM", () => {
    cleanup();
    process.exit(0);
  });
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  runAgent().catch((error) => {
    console.error(error);
    process.exit(1);
  });
}
