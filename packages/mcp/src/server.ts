#!/usr/bin/env node
import { Server } from "@modelcontextprotocol/sdk/server/index.js";
import { StdioServerTransport } from "@modelcontextprotocol/sdk/server/stdio.js";
import { CallToolRequestSchema, ListToolsRequestSchema } from "@modelcontextprotocol/sdk/types.js";
import { pathToFileURL } from "node:url";

import { WindowsControlRuntime } from "@windows-control-mcp/core";

const runtime = new WindowsControlRuntime(process.env);

function toMcpTool(tool: ReturnType<WindowsControlRuntime["listTools"]>[number]) {
  return {
    name: tool.name,
    title: tool.title,
    description: tool.description,
    inputSchema: tool.inputSchema,
    annotations: {
      destructiveHint: false,
      idempotentHint: tool.risk === "read" || tool.risk === "observe",
      openWorldHint: tool.provider !== "core"
    }
  };
}

export function createServer(): Server {
  const server = new Server(
    {
      name: "windows-control-mcp",
      version: "0.1.0"
    },
    {
      capabilities: {
        tools: {}
      }
    }
  );

  server.setRequestHandler(ListToolsRequestSchema, async () => ({
    tools: runtime.listTools().map(toMcpTool)
  }));

  server.setRequestHandler(CallToolRequestSchema, async (request) => {
    const result = await runtime.runTool(request.params.name, request.params.arguments ?? {});
    return {
      isError: !result.ok,
      content: [
        {
          type: "text",
          text: JSON.stringify(result, null, 2)
        }
      ]
    };
  });

  return server;
}

export async function main(): Promise<void> {
  const server = createServer();
  const transport = new StdioServerTransport();
  await server.connect(transport);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error) => {
    console.error(error);
    process.exit(1);
  });
}
