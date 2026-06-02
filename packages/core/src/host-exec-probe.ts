import { execFile, spawn, type ChildProcess } from "node:child_process";
import { randomUUID } from "node:crypto";
import { existsSync } from "node:fs";
import net from "node:net";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

import type { JsonObject, RuntimeEnv } from "./types.js";
import {
  asWindowsHostStatus,
  windowsHostStatusFromCode,
  windowsHostStatusFromTransportError,
  windowsHostStatusReason,
  withWindowsHostStatus
} from "./windows-host-status.js";

const execFileAsync = promisify(execFile);

type PendingPipeRequest = {
  resolve: (value: JsonObject) => void;
  reject: (error: unknown) => void;
  timer: NodeJS.Timeout;
};

type NamedPipeHostClient = {
  request(payload: JsonObject): Promise<JsonObject>;
  shutdown(): Promise<void>;
  kill(): void;
};

const namedPipeClients = new Map<string, Promise<NamedPipeHostClient>>();

export class HostExecProbeError extends Error {
  constructor(
    public readonly code: string,
    message: string,
    public readonly payload: JsonObject
  ) {
    super(message);
    this.name = "HostExecProbeError";
  }
}

function hostTransportError(error: unknown, fallbackCode = "provider_unavailable"): HostExecProbeError {
  const code = error instanceof HostExecProbeError ? error.code : fallbackCode;
  const payload = error instanceof HostExecProbeError
    ? error.payload
    : {};
  return new HostExecProbeError(
    code,
    error instanceof Error ? error.message : String(error),
    {
      ...payload,
      ok: false,
      code,
      hostTransportFailure: true,
      windowsStatus: error instanceof HostExecProbeError
        ? asWindowsHostStatus(payload.windowsStatus, windowsHostStatusFromCode(code))
        : windowsHostStatusFromTransportError(error),
      windowsStatusReason: payload.windowsStatusReason ?? windowsHostStatusReason(error)
    }
  );
}

function repositoryRoot(): string {
  return resolve(dirname(fileURLToPath(import.meta.url)), "..", "..", "..", "..");
}

export function hostDllPath(env: RuntimeEnv = process.env): string {
  return env.WINDOWS_CONTROL_MCP_HOST_DLL
    ?? resolve(repositoryRoot(), "host", "WindowsControl.Host", "bin", "Release", "net10.0-windows", "WindowsControl.Host.dll");
}

export function isHostExecProbeAvailable(env: RuntimeEnv = process.env): boolean {
  return existsSync(hostDllPath(env));
}

function validateHostPayload(payload: JsonObject): JsonObject {
  const payloadWithStatus = withWindowsHostStatus(payload);
  if (payload.ok === false) {
    throw new HostExecProbeError(
      typeof payloadWithStatus.code === "string" ? payloadWithStatus.code : "provider_unavailable",
      String(payloadWithStatus.message ?? payloadWithStatus.code ?? "Windows host exec-probe failed."),
      payloadWithStatus
    );
  }
  return payloadWithStatus;
}

function parseHostPayload(stdout: string | Buffer): JsonObject {
  const text = stdout.toString().trim();
  if (!text) {
    throw new Error("Windows host exec-probe returned an empty response.");
  }

  return validateHostPayload(JSON.parse(text) as JsonObject);
}

async function delay(ms: number): Promise<void> {
  await new Promise((resolveDelay) => setTimeout(resolveDelay, ms));
}

async function connectPipeWithRetry(pipePath: string, timeoutMs = 5000): Promise<net.Socket> {
  const startedAt = Date.now();
  let lastError: unknown;
  while (Date.now() - startedAt < timeoutMs) {
    try {
      return await new Promise<net.Socket>((resolveSocket, rejectSocket) => {
        const socket = net.createConnection(pipePath, () => resolveSocket(socket));
        socket.once("error", rejectSocket);
      });
    } catch (error) {
      lastError = error;
      await delay(50);
    }
  }
  throw lastError ?? new Error("Timed out connecting to Windows host named pipe.");
}

function createPipeClient(socket: net.Socket, child: ChildProcess): NamedPipeHostClient {
  let buffer = "";
  let closed = false;
  const pending: PendingPipeRequest[] = [];

  function rejectPending(error: unknown): void {
    while (pending.length > 0) {
      const next = pending.shift();
      if (next) {
        clearTimeout(next.timer);
        next.reject(error);
      }
    }
  }

  socket.setEncoding("utf8");
  socket.on("data", (chunk) => {
    buffer += chunk;
    while (buffer.includes("\n")) {
      const index = buffer.indexOf("\n");
      const line = buffer.slice(0, index).trim();
      buffer = buffer.slice(index + 1);
      if (!line) {
        continue;
      }
      const next = pending.shift();
      if (!next) {
        continue;
      }
      clearTimeout(next.timer);
      try {
        next.resolve(validateHostPayload(JSON.parse(line) as JsonObject));
      } catch (error) {
        next.reject(error);
      }
    }
  });
  socket.once("error", (error) => {
    closed = true;
    rejectPending(error);
  });
  socket.once("close", () => {
    closed = true;
    rejectPending(new Error("Windows host named pipe closed."));
  });
  child.once("exit", (code) => {
    closed = true;
    rejectPending(new Error(`Windows host process exited with code ${code ?? "unknown"}.`));
  });

  return {
    request(payload: JsonObject): Promise<JsonObject> {
      if (closed || child.exitCode !== null) {
        return Promise.reject(new Error("Windows host named pipe is not running."));
      }

      return new Promise<JsonObject>((resolveRequest, rejectRequest) => {
        const timer = setTimeout(() => {
          const index = pending.findIndex((item) => item.reject === rejectRequest);
          if (index >= 0) {
            pending.splice(index, 1);
          }
          rejectRequest(new Error("Windows host named pipe request timed out."));
        }, 15_000);
        pending.push({ resolve: resolveRequest, reject: rejectRequest, timer });
        socket.write(`${JSON.stringify(payload)}\n`, "utf8", (error) => {
          if (error) {
            clearTimeout(timer);
            const index = pending.findIndex((item) => item.reject === rejectRequest);
            if (index >= 0) {
              pending.splice(index, 1);
            }
            rejectRequest(error);
          }
        });
      });
    },
    async shutdown(): Promise<void> {
      if (!closed && child.exitCode === null) {
        await this.request({ command: "shutdown" }).catch(() => undefined);
      }
      socket.end();
      if (child.exitCode === null) {
        await Promise.race([
          new Promise<void>((resolveExit) => {
            child.once("exit", () => resolveExit());
          }),
          delay(1000)
        ]);
      }
      if (child.exitCode === null) {
        child.kill();
      }
      closed = true;
      rejectPending(new Error("Windows host named pipe was shut down."));
    },
    kill(): void {
      closed = true;
      socket.destroy();
      if (child.exitCode === null) {
        child.kill();
      }
      rejectPending(new Error("Windows host named pipe was killed."));
    }
  };
}

async function createNamedPipeHostClient(env: RuntimeEnv): Promise<NamedPipeHostClient> {
  const dll = hostDllPath(env);
  if (!existsSync(dll)) {
    throw hostTransportError(new Error(`Windows host named-pipe server is not built: ${dll}`));
  }

  const pipeName = `windows-control-mcp-${process.pid}-${Date.now()}-${randomUUID()}`;
  const pipePath = `\\\\.\\pipe\\${pipeName}`;
  const child = spawn("dotnet", [dll, "serve-named-pipe", "--name", pipeName], {
    windowsHide: true,
    stdio: ["ignore", "pipe", "pipe"]
  });

  let stderr = "";
  child.stderr.on("data", (chunk) => {
    stderr += chunk.toString();
    if (stderr.length > 8192) {
      stderr = stderr.slice(-8192);
    }
  });

  const socket = await connectPipeWithRetry(pipePath).catch((error) => {
    if (child.exitCode === null) {
      child.kill();
    }
    const suffix = stderr.trim() ? ` ${stderr.trim()}` : "";
    throw hostTransportError(new Error(`${error instanceof Error ? error.message : String(error)}${suffix}`));
  });

  const client = createPipeClient(socket, child);
  process.once("exit", () => client.kill());
  return client;
}

function namedPipeClientKey(env: RuntimeEnv): string {
  return hostDllPath(env);
}

async function getNamedPipeHostClient(env: RuntimeEnv): Promise<NamedPipeHostClient> {
  const key = namedPipeClientKey(env);
  let pending = namedPipeClients.get(key);
  if (!pending) {
    pending = createNamedPipeHostClient(env);
    namedPipeClients.set(key, pending);
    pending.catch(() => {
      if (namedPipeClients.get(key) === pending) {
        namedPipeClients.delete(key);
      }
    });
  }
  return pending;
}

async function runHostNamedPipe(command: string, args: JsonObject, env: RuntimeEnv): Promise<JsonObject> {
  const key = namedPipeClientKey(env);
  try {
    const client = await getNamedPipeHostClient(env);
    return await client.request({ command, args });
  } catch (error) {
    if (error instanceof HostExecProbeError) {
      throw error;
    }
    namedPipeClients.delete(key);
    throw hostTransportError(error);
  }
}

export async function runHostExecProbe(command: string, args: string[] = [], env: RuntimeEnv = process.env): Promise<JsonObject> {
  const dll = hostDllPath(env);
  if (!existsSync(dll)) {
    throw hostTransportError(new Error(`Windows host exec-probe is not built: ${dll}`));
  }

  try {
    const { stdout } = await execFileAsync("dotnet", [dll, command, ...args], {
      windowsHide: true,
      timeout: 15_000,
      maxBuffer: 1024 * 1024
    });
    return parseHostPayload(stdout);
  } catch (error) {
    const stdout = (error as { stdout?: string | Buffer }).stdout;
    if (stdout) {
      return parseHostPayload(stdout);
    }
    throw hostTransportError(error);
  }
}

async function runHostCommand(command: string, pipeArgs: JsonObject, execArgs: string[], env: RuntimeEnv): Promise<JsonObject> {
  const transport = (env.WINDOWS_CONTROL_MCP_HOST_TRANSPORT ?? "named-pipe").toLowerCase();
  if (transport !== "exec-probe") {
    try {
      return await runHostNamedPipe(command, pipeArgs, env);
    } catch (error) {
      if (error instanceof HostExecProbeError) {
        if (error.payload.hostTransportFailure === true) {
          return runHostExecProbe(command, execArgs, env);
        }
        throw error;
      }
      return runHostExecProbe(command, execArgs, env);
    }
  }

  return runHostExecProbe(command, execArgs, env);
}

export async function shutdownHostTransport(env: RuntimeEnv = process.env): Promise<void> {
  const key = namedPipeClientKey(env);
  const pending = namedPipeClients.get(key);
  namedPipeClients.delete(key);
  const client = await pending?.catch(() => null);
  await client?.shutdown();
}

export async function hostWindowList(limit: number, includeUntitled: boolean, env: RuntimeEnv = process.env): Promise<JsonObject> {
  const args = ["--limit", String(Math.max(1, Math.min(limit, 200)))];
  if (includeUntitled) {
    args.push("--include-untitled");
  }
  return runHostCommand("window.list", { limit: Math.max(1, Math.min(limit, 200)), includeUntitled }, args, env);
}

export async function hostWindowActive(env: RuntimeEnv = process.env): Promise<JsonObject> {
  return runHostCommand("window.active", {}, [], env);
}

export async function hostWindowFocus(windowHandleHash: string, env: RuntimeEnv = process.env): Promise<JsonObject> {
  return runHostCommand("window.focus", { windowHandleHash }, ["--window-handle-hash", windowHandleHash], env);
}

export async function hostWindowRestore(windowHandleHash: string, env: RuntimeEnv = process.env): Promise<JsonObject> {
  return runHostCommand("window.restore", { windowHandleHash }, ["--window-handle-hash", windowHandleHash], env);
}

export async function hostPointerMove(x: number, y: number, env: RuntimeEnv = process.env): Promise<JsonObject> {
  const safeX = Math.trunc(x);
  const safeY = Math.trunc(y);
  return runHostCommand("pointer.move", { x: safeX, y: safeY }, ["--x", String(safeX), "--y", String(safeY)], env);
}

export async function hostPointerClick(x: number, y: number, env: RuntimeEnv = process.env): Promise<JsonObject> {
  const safeX = Math.trunc(x);
  const safeY = Math.trunc(y);
  return runHostCommand("pointer.click", { x: safeX, y: safeY }, ["--x", String(safeX), "--y", String(safeY)], env);
}

export async function hostInputType(text: string, env: RuntimeEnv = process.env): Promise<JsonObject> {
  return runHostCommand("input.type", { text }, ["--text", text], env);
}

export async function hostInputKey(key: string, env: RuntimeEnv = process.env): Promise<JsonObject> {
  return runHostCommand("input.key", { key }, ["--key", key], env);
}

export async function hostClipboardGet(maxChars: number, includeText: boolean, env: RuntimeEnv = process.env): Promise<JsonObject> {
  const args = ["--max-chars", String(Math.max(0, Math.min(maxChars, 200000)))];
  if (includeText) {
    args.push("--include-text");
  }
  return runHostCommand("clipboard.get", { maxChars: Math.max(0, Math.min(maxChars, 200000)), includeText }, args, env);
}

export async function hostScreenshotCapture(outputPath: string, windowHandleHash?: string, env: RuntimeEnv = process.env): Promise<JsonObject> {
  const args = ["--output", outputPath];
  pushOptionalArg(args, "--window-handle-hash", windowHandleHash);
  return runHostCommand("screenshot.capture", { output: outputPath, windowHandleHash }, args, env);
}

function pushOptionalArg(args: string[], flag: string, value: unknown): void {
  if (typeof value === "string" && value.trim().length > 0) {
    args.push(flag, value);
  }
}

export function hostUiaArgs(query: JsonObject, timeoutMs: number): string[] {
  const args = ["--timeout-ms", String(Math.max(50, Math.min(timeoutMs, 5000)))];
  pushOptionalArg(args, "--name", query.name);
  pushOptionalArg(args, "--automation-id", query.automationId);
  pushOptionalArg(args, "--control-type", query.controlType);
  pushOptionalArg(args, "--class-name", query.className);
  pushOptionalArg(args, "--window-handle-hash", query.windowHandleHash);
  pushOptionalArg(args, "--runtime-id-hash", query.runtimeIdHash);
  return args;
}

function hostUiaPipeArgs(query: JsonObject, timeoutMs: number): JsonObject {
  return {
    name: query.name,
    automationId: query.automationId,
    controlType: query.controlType,
    className: query.className,
    windowHandleHash: query.windowHandleHash,
    runtimeIdHash: query.runtimeIdHash,
    timeoutMs: Math.max(50, Math.min(timeoutMs, 5000))
  };
}

export async function hostUiaFind(query: JsonObject, timeoutMs: number, env: RuntimeEnv = process.env): Promise<JsonObject> {
  return runHostCommand("uia.find", hostUiaPipeArgs(query, timeoutMs), hostUiaArgs(query, timeoutMs), env);
}

export async function hostUiaInvoke(query: JsonObject, timeoutMs: number, env: RuntimeEnv = process.env): Promise<JsonObject> {
  return runHostCommand("uia.invoke", hostUiaPipeArgs(query, timeoutMs), hostUiaArgs(query, timeoutMs), env);
}

export async function hostUiaScroll(
  query: JsonObject,
  direction: string,
  amount: number,
  timeoutMs: number,
  env: RuntimeEnv = process.env
): Promise<JsonObject> {
  return runHostCommand("uia.scroll", {
    ...hostUiaPipeArgs(query, timeoutMs),
    direction,
    amount: Math.max(1, Math.min(amount, 20))
  }, [
    ...hostUiaArgs(query, timeoutMs),
    "--direction",
    direction,
    "--amount",
    String(Math.max(1, Math.min(amount, 20)))
  ], env);
}

export async function hostUiaSetValue(
  query: JsonObject,
  value: string,
  timeoutMs: number,
  env: RuntimeEnv = process.env
): Promise<JsonObject> {
  return runHostCommand("uia.setValue", {
    ...hostUiaPipeArgs(query, timeoutMs),
    value
  }, [
    ...hostUiaArgs(query, timeoutMs),
    "--value",
    value
  ], env);
}

export async function hostUiaSelect(
  query: JsonObject,
  value: string,
  timeoutMs: number,
  env: RuntimeEnv = process.env
): Promise<JsonObject> {
  return runHostCommand("uia.select", {
    ...hostUiaPipeArgs(query, timeoutMs),
    value
  }, [
    ...hostUiaArgs(query, timeoutMs),
    "--value",
    value
  ], env);
}
