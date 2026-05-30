import { execFile } from "node:child_process";
import { randomUUID } from "node:crypto";
import { mkdir, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { promisify } from "node:util";

import type { JsonObject, RuntimeEnv } from "./types.js";

const execFileAsync = promisify(execFile);
const MAX_OUTPUT_CHARS = 120_000;

function clampTimeout(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value)
    ? Math.max(100, Math.min(value, 60_000))
    : 5000;
}

function truncate(text: string): string {
  return text.length > MAX_OUTPUT_CHARS ? `${text.slice(0, MAX_OUTPUT_CHARS)}\n[truncated]` : text;
}

function runtimeDir(env: RuntimeEnv): string {
  return env.WINDOWS_CONTROL_MCP_RUNTIME_DIR
    ?? join(env.LOCALAPPDATA ?? process.cwd(), "WindowsControlMcp");
}

export async function runArgvOnly(input: {
  argv: unknown;
  cwd?: unknown;
  timeoutMs?: unknown;
}): Promise<JsonObject> {
  if (!Array.isArray(input.argv) || input.argv.length === 0 || !input.argv.every((item) => typeof item === "string" && item.length > 0)) {
    throw new Error("exec.run requires a non-empty argv string array.");
  }

  const [file, ...args] = input.argv;
  if (file.includes("\0") || args.some((arg) => arg.includes("\0"))) {
    throw new Error("exec.run argv must not contain null bytes.");
  }

  const timeoutMs = clampTimeout(input.timeoutMs);
  const cwd = typeof input.cwd === "string" && input.cwd.length > 0 ? input.cwd : undefined;

  try {
    const { stdout, stderr } = await execFileAsync(file, args, {
      cwd,
      timeout: timeoutMs,
      windowsHide: true,
      shell: false,
      maxBuffer: 1024 * 1024
    });

    return {
      argv: input.argv,
      cwd: cwd ?? null,
      exitCode: 0,
      stdout: truncate(stdout),
      stderr: truncate(stderr),
      stdoutBytes: Buffer.byteLength(stdout),
      stderrBytes: Buffer.byteLength(stderr),
      timedOut: false,
      shell: false
    };
  } catch (error) {
    const execError = error as Error & { code?: number | string; signal?: string; stdout?: string; stderr?: string; killed?: boolean };
    return {
      argv: input.argv,
      cwd: cwd ?? null,
      exitCode: typeof execError.code === "number" ? execError.code : null,
      signal: execError.signal ?? null,
      stdout: truncate(execError.stdout ?? ""),
      stderr: truncate(execError.stderr ?? ""),
      stdoutBytes: Buffer.byteLength(execError.stdout ?? ""),
      stderrBytes: Buffer.byteLength(execError.stderr ?? ""),
      timedOut: execError.killed === true,
      shell: false,
      error: execError.message
    };
  }
}

export async function createAdminRequest(env: RuntimeEnv, input: {
  action: unknown;
  reason: unknown;
  expectedImpact?: unknown;
}): Promise<JsonObject> {
  const action = typeof input.action === "string" ? input.action.trim() : "";
  const reason = typeof input.reason === "string" ? input.reason.trim() : "";
  if (!action) {
    throw new Error("admin.request requires action.");
  }
  if (!reason) {
    throw new Error("admin.request requires reason unless an automation profile supplies one.");
  }

  const id = `admin_${randomUUID()}`;
  const dir = join(runtimeDir(env), "pending-admin");
  const path = join(dir, `${id}.json`);
  const request = {
    id,
    status: "pending",
    createdAt: new Date().toISOString(),
    action,
    reason,
    expectedImpact: Array.isArray(input.expectedImpact) ? input.expectedImpact : [],
    brokerRequired: true
  };

  await mkdir(dir, { recursive: true });
  await writeFile(path, `${JSON.stringify(request, null, 2)}\n`, "utf8");
  return {
    request,
    path
  };
}

export async function writeAuditRecord(env: RuntimeEnv, input: {
  auditId?: string;
  action: string;
  capability: string;
  profile: string;
  reason: string;
  summary: JsonObject;
}): Promise<JsonObject> {
  const id = typeof input.auditId === "string" && input.auditId.length > 0 ? input.auditId : `audit_${randomUUID()}`;
  const dir = join(runtimeDir(env), "audit");
  const path = join(dir, `${id}.json`);
  const record = {
    id,
    createdAt: new Date().toISOString(),
    action: input.action,
    capability: input.capability,
    profile: input.profile,
    reason: input.reason,
    summary: input.summary
  };

  await mkdir(dir, { recursive: true });
  await writeFile(path, `${JSON.stringify(record, null, 2)}\n`, "utf8");
  return {
    auditId: id,
    auditPath: path
  };
}
