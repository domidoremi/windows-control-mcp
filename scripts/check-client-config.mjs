import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, readdirSync, statSync } from "node:fs";
import { join, resolve } from "node:path";

const root = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const serverPath = join(root, "packages", "mcp", "dist", "src", "server.js");
const oldOpenClawPath = ["G:", "dev", "workspaces", "openclaw"].join("\\");
const configPath = join(process.env.APPDATA ?? "", "Claude", "claude_desktop_config.json");
const nodeCommand = execFileSync(process.platform === "win32" ? "where.exe" : "which", ["node"], { encoding: "utf8" })
  .split(/\r?\n/)
  .map((line) => line.trim())
  .find(Boolean) ?? process.execPath;

assert.ok(existsSync(serverPath), `MCP server build output is missing: ${serverPath}`);

const filesToScan = [
  "package.json",
  "pnpm-workspace.yaml",
  "tsconfig.base.json"
];

const offenders = [];
for (const file of filesToScan) {
  const path = join(root, file);
  if (!existsSync(path)) {
    continue;
  }
  const text = readFileSync(path, "utf8");
  if (text.includes(oldOpenClawPath) && file !== "README.md" && file !== "docs/evidence/RECOVERY_EVIDENCE.md") {
    offenders.push(file);
  }
}

for (const dir of ["packages", "scripts"]) {
  const rootDir = join(root, dir);
  if (!existsSync(rootDir)) {
    continue;
  }
  const stack = [rootDir];
  while (stack.length > 0) {
    const current = stack.pop();
    for (const entry of readdirSync(current)) {
      const path = join(current, entry);
      const stat = statSync(path);
      if (stat.isDirectory()) {
        if (entry !== "dist" && entry !== "node_modules") {
          stack.push(path);
        }
        continue;
      }
      if (!/\.(json|js|mjs|ts|ps1|yaml|yml)$/i.test(entry)) {
        continue;
      }
      const text = readFileSync(path, "utf8");
      if (text.includes(oldOpenClawPath)) {
        offenders.push(path.slice(root.length + 1));
      }
    }
  }
}

assert.deepEqual(offenders, [], "active project docs/config still reference old OpenClaw source-of-truth paths");

console.log(JSON.stringify({
  ok: true,
  serverPath,
  configPath,
  templates: {
    command: nodeCommand,
    args: [serverPath],
    env: {
      WINDOWS_CONTROL_MCP_PROFILE: "desktop-auto",
      WINDOWS_CONTROL_MCP_HOST_TRANSPORT: "named-pipe"
    }
  }
}));
