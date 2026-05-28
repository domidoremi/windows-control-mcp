#!/usr/bin/env node
import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { clearInfo, isProcessAlive, readInfo, runtimeDir } from "./runtime-files.js";

const command = process.argv[2] ?? "status";

function print(value: unknown): void {
  console.log(JSON.stringify(value, null, 2));
}

function currentStatus() {
  const info = readInfo();
  if (!info) {
    return { status: "stopped" as const, runtimeDir: runtimeDir() };
  }
  if (!isProcessAlive(info.pid)) {
    return { status: "stale" as const, runtimeDir: runtimeDir(), info };
  }
  return { status: "running" as const, runtimeDir: runtimeDir(), info };
}

async function waitForRunning(timeoutMs = 3000): Promise<ReturnType<typeof currentStatus>> {
  const started = Date.now();
  while (Date.now() - started < timeoutMs) {
    const status = currentStatus();
    if (status.status === "running") {
      return status;
    }
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  return currentStatus();
}

async function start(): Promise<void> {
  const before = currentStatus();
  if (before.status === "running") {
    print({ ...before, duplicateStarted: false });
    return;
  }
  if (before.status === "stale") {
    clearInfo();
  }

  const here = dirname(fileURLToPath(import.meta.url));
  const serverPath = join(here, "server.js");
  if (!existsSync(serverPath)) {
    throw new Error(`Agent server entry not found: ${serverPath}`);
  }

  const child = spawn(process.execPath, [serverPath], {
    detached: true,
    stdio: "ignore",
    windowsHide: true,
    env: {
      ...process.env
    }
  });
  child.unref();

  const after = await waitForRunning();
  print({ ...after, duplicateStarted: false });
}

function status(): void {
  print(currentStatus());
}

function stop(): void {
  const current = currentStatus();
  if (current.status !== "running") {
    if (current.status === "stale") {
      clearInfo();
    }
    print({ ...current, stopped: false });
    return;
  }

  process.kill(current.info.pid, "SIGTERM");
  clearInfo();
  print({ ...current, stopped: true });
}

try {
  if (command === "start") {
    await start();
  } else if (command === "status") {
    status();
  } else if (command === "stop") {
    stop();
  } else {
    print({ status: "error", error: `Unknown command: ${command}` });
    process.exitCode = 1;
  }
} catch (error) {
  print({ status: "error", error: error instanceof Error ? error.message : String(error) });
  process.exitCode = 1;
}
