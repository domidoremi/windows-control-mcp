import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export type AgentRuntimeInfo = {
  pid: number;
  port: number;
  token: string;
  startedAt: string;
};

export function runtimeDir(): string {
  return process.env.WINDOWS_CONTROL_MCP_RUNTIME_DIR
    ?? join(process.env.LOCALAPPDATA ?? process.cwd(), "WindowsControlMcp");
}

export function runtimeFile(name: string): string {
  return join(runtimeDir(), name);
}

export function ensureRuntimeDir(): string {
  const dir = runtimeDir();
  mkdirSync(dir, { recursive: true });
  return dir;
}

export function readInfo(): AgentRuntimeInfo | null {
  const file = runtimeFile("agent.json");
  if (!existsSync(file)) {
    return null;
  }
  try {
    return JSON.parse(readFileSync(file, "utf8")) as AgentRuntimeInfo;
  } catch {
    return null;
  }
}

export function writeInfo(info: AgentRuntimeInfo): void {
  ensureRuntimeDir();
  writeFileSync(runtimeFile("agent.json"), `${JSON.stringify(info, null, 2)}\n`, { encoding: "utf8" });
}

export function clearInfo(): void {
  const file = runtimeFile("agent.json");
  if (existsSync(file)) {
    rmSync(file, { force: true });
  }
}

export function isProcessAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}
