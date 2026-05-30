import { randomUUID } from "node:crypto";
import { execFile } from "node:child_process";
import { writeFile } from "node:fs/promises";
import { performance } from "node:perf_hooks";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

export type JsonObject = Record<string, unknown>;
export type RuntimeEnv = Record<string, string | undefined>;
const execFileAsync = promisify(execFile);
type MaaNativeBinding = JsonObject & {
  Global?: {
    version?: string;
    version_from_macro?: string;
  };
  Win32Controller?: {
    new(
      hwnd: string,
      screencapMethod: string,
      mouseMethod: string,
      keyboardMethod: string
    ): MaaNativeController;
    find(): Promise<[string, string, string][] | null>;
  };
  Win32ScreencapMethod?: JsonObject;
  Win32InputMethod?: JsonObject;
  Tasker?: unknown;
  Resource?: unknown;
};

type MaaNativeController = {
  destroy(): void;
  post_connection(): MaaNativeJob<unknown>;
  post_screencap(): MaaNativeJob<ArrayBuffer | null>;
  post_click(x: number, y: number, contact?: number, pressure?: number): MaaNativeJob<unknown>;
  post_scroll(dx: number, dy: number): MaaNativeJob<unknown>;
  get connected(): boolean;
  get resolution(): [number, number] | null;
};

type MaaNativeJob<T> = {
  wait(): Promise<unknown> & {
    succeeded: Promise<boolean>;
    get(): Promise<T>;
  };
};

export class MaaProviderError extends Error {
  constructor(
    public readonly code: "provider_unavailable" | "validation_failed" | "intrusive_ack_required" | "target_not_found" | "permission_boundary",
    message: string,
    public readonly evidence: JsonObject = {}
  ) {
    super(message);
    this.name = "MaaProviderError";
  }
}

const HIGH_RISK_ACTIONS = new Set([
  "Command",
  "Custom",
  "StartApp",
  "StopApp",
  "Shell",
  "PowerShell",
  "Exec",
  "Adb",
  "Install",
  "Uninstall"
]);

function asObject(value: unknown): JsonObject {
  return value && typeof value === "object" && !Array.isArray(value) ? value as JsonObject : {};
}

function asString(value: unknown, fallback = ""): string {
  return typeof value === "string" ? value : fallback;
}

function asNumber(value: unknown, fallback: number): number {
  return typeof value === "number" && Number.isFinite(value) ? value : fallback;
}

function mockEnabled(env: RuntimeEnv): boolean {
  return env.WINDOWS_CONTROL_MCP_MAA_MOCK === "1";
}

function workerPath(): string {
  return join(dirname(fileURLToPath(import.meta.url)), "native-worker.js");
}

async function loadNativeBinding(): Promise<MaaNativeBinding> {
  const packageName = "@maaxyz/maa-node";
  const module = await import(packageName) as JsonObject;
  return asObject(module.default ?? module["module.exports"] ?? module) as MaaNativeBinding;
}

async function detectMode(env: RuntimeEnv): Promise<"mock" | "native"> {
  if (mockEnabled(env)) {
    return "mock";
  }
  await loadNativeBinding();
  return "native";
}

function targetBounds(query: JsonObject): JsonObject {
  const bounds = asObject(query.bounds);
  return {
    left: asNumber(bounds.left, 0),
    top: asNumber(bounds.top, 0),
    width: Math.max(1, asNumber(bounds.width, 120)),
    height: Math.max(1, asNumber(bounds.height, 40))
  };
}

function centerOfBounds(bounds: JsonObject): { x: number; y: number } {
  return {
    x: Math.round(asNumber(bounds.left, 0) + asNumber(bounds.width, 1) / 2),
    y: Math.round(asNumber(bounds.top, 0) + asNumber(bounds.height, 1) / 2)
  };
}

async function waitForJob<T>(job: MaaNativeJob<T>, action: string): Promise<T> {
  const waiter = job.wait();
  await waiter;
  const succeeded = await waiter.succeeded;
  if (!succeeded) {
    throw new MaaProviderError("provider_unavailable", `Maa native ${action} job failed.`, { action });
  }
  return waiter.get();
}

async function runIsolatedNative(command: string, target: JsonObject, args: JsonObject, env: RuntimeEnv): Promise<JsonObject> {
  const payload = JSON.stringify({ command, target, args, env: safeWorkerEnv(env) });
  try {
    const { stdout } = await execFileAsync(process.execPath, [workerPath(), payload], {
      timeout: 20_000,
      windowsHide: true,
      maxBuffer: 1024 * 1024
    });
    const response = JSON.parse(stdout.trim()) as JsonObject;
    if (response.ok === true) {
      return asObject(response.data);
    }
    const error = asObject(response.error);
    throw new MaaProviderError("provider_unavailable", asString(error.message, "Maa native worker failed."), {
      workerIsolated: true,
      errorName: error.name ?? null,
      ...asObject(error.evidence)
    });
  } catch (error) {
    if (error instanceof MaaProviderError) {
      throw error;
    }
    const exitCode = (error as { code?: unknown }).code;
    const signal = (error as { signal?: unknown }).signal;
    const stderr = (error as { stderr?: unknown }).stderr;
    const stdout = (error as { stdout?: unknown }).stdout;
    throw new MaaProviderError("provider_unavailable", "Maa native worker crashed or timed out.", {
      workerIsolated: true,
      exitCode: typeof exitCode === "number" ? exitCode : null,
      signal: typeof signal === "string" ? signal : null,
      errorName: error instanceof Error ? error.name : typeof error,
      stderrTail: typeof stderr === "string" ? stderr.slice(-2000) : null,
      stdoutTail: typeof stdout === "string" ? stdout.slice(-2000) : null
    });
  }
}

function safeWorkerEnv(env: RuntimeEnv): RuntimeEnv {
  return {
    WINDOWS_CONTROL_MCP_MAA_MOCK: env.WINDOWS_CONTROL_MCP_MAA_MOCK,
    WINDOWS_CONTROL_MCP_MAA_CONTROLLER: env.WINDOWS_CONTROL_MCP_MAA_CONTROLLER
  };
}

function maaTarget(route: "maa-ocr" | "maa-template", query: JsonObject, mode: "mock" | "native"): JsonObject {
  const targetId = `maa:${route}:${randomUUID()}`;
  const captureReliable = mode === "native";
  return {
    targetId,
    route,
    provider: "maa",
    mode,
    bounds: targetBounds(query),
    confidence: route === "maa-ocr" ? 0.82 : 0.86,
    stalenessMs: 0,
    query,
    windowHandleHash: query.windowHandleHash ?? null,
    captureMethod: mode === "native" ? route : "maa-mock-resolver",
    captureReliable,
    fallbackRequired: !captureReliable,
    actionEligible: false
  };
}

function maaWin32Target(query: JsonObject, mode: "mock" | "native", window: JsonObject = {}): JsonObject {
  const targetId = `maa:maa-win32-region:${randomUUID()}`;
  const bounds = targetBounds(query);
  const captureReliable = mode === "native";
  return {
    targetId,
    route: "maa-win32-region",
    provider: "maa",
    mode,
    bounds,
    confidence: 1,
    stalenessMs: 0,
    query,
    windowTitle: window.windowTitle ?? query.windowTitle ?? query.windowName ?? query.title ?? null,
    className: window.className ?? query.className ?? null,
    nativeDesktopHandle: window.nativeDesktopHandle ?? null,
    captureMethod: mode === "native" ? "maa-win32-background" : "maa-mock-background",
    captureReliable,
    fallbackRequired: !captureReliable,
    actionEligible: true
  };
}

async function findNativeWindow(native: MaaNativeBinding, query: JsonObject): Promise<JsonObject> {
  if (!native.Win32Controller) {
    throw new MaaProviderError("provider_unavailable", "Maa Win32Controller is unavailable.", {
      hasWin32Controller: false
    });
  }

  const title = asString(query.windowTitle, asString(query.windowName, asString(query.title))).trim();
  const className = asString(query.className).trim();
  if (!title && !className) {
    throw new MaaProviderError("validation_failed", "Maa native Win32 targets require windowTitle/windowName/title or className.", {
      titleProvided: false,
      classNameProvided: false
    });
  }

  const windows = await native.Win32Controller.find();
  const candidates = Array.isArray(windows) ? windows : [];
  const found = candidates.find((item) => {
    const itemTitle = String(item[2] ?? "");
    const itemClass = String(item[1] ?? "");
    return (!title || itemTitle === title || itemTitle.includes(title))
      && (!className || itemClass === className);
  });
  if (!found) {
    throw new MaaProviderError("target_not_found", "Maa native window query did not match a current desktop window.", {
      title,
      className,
      candidateCount: candidates.length
    });
  }

  return {
    nativeDesktopHandle: String(found[0]),
    className: String(found[1] ?? ""),
    windowTitle: String(found[2] ?? "")
  };
}

function createNativeWin32Controller(native: MaaNativeBinding, target: JsonObject): MaaNativeController {
  if (!native.Win32Controller) {
    throw new MaaProviderError("provider_unavailable", "Maa Win32Controller is unavailable.", {
      hasWin32Controller: false
    });
  }
  const handle = asString(target.nativeDesktopHandle);
  if (!handle) {
    throw new MaaProviderError("validation_failed", "Maa native target does not contain an internal desktop handle.", {
      targetId: target.targetId
    });
  }

  const screencapMethod = String(native.Win32ScreencapMethod?.Background ?? native.Win32ScreencapMethod?.PrintWindow ?? "");
  const inputMethod = String(native.Win32InputMethod?.PostMessage ?? native.Win32InputMethod?.SendMessage ?? "");
  if (!screencapMethod || !inputMethod) {
    throw new MaaProviderError("provider_unavailable", "Maa Win32 background screencap or PostMessage input method is unavailable.", {
      hasBackgroundScreencap: Boolean(screencapMethod),
      hasPostMessageInput: Boolean(inputMethod)
    });
  }

  return new native.Win32Controller(handle, screencapMethod, inputMethod, inputMethod);
}

function scanPipelineNode(value: unknown, path: string, blockedActions: JsonObject[]): number {
  if (Array.isArray(value)) {
    return value.reduce((count, item, index) => count + scanPipelineNode(item, `${path}[${index}]`, blockedActions), 0);
  }
  if (!value || typeof value !== "object") {
    return 0;
  }

  let actionCount = 0;
  for (const [key, child] of Object.entries(value as JsonObject)) {
    const childPath = path ? `${path}.${key}` : key;
    if (typeof child === "string" && ["action", "type", "name"].includes(key) && HIGH_RISK_ACTIONS.has(child)) {
      blockedActions.push({ path: childPath, action: child });
      actionCount += 1;
      continue;
    }
    if (["action", "type", "name"].includes(key) && typeof child === "string") {
      actionCount += 1;
    }
    actionCount += scanPipelineNode(child, childPath, blockedActions);
  }
  return actionCount;
}

export async function maaHealth(env: RuntimeEnv): Promise<JsonObject> {
  const startedAt = performance.now();
  if (mockEnabled(env)) {
    return {
      provider: "maa",
      status: "available",
      latencyMs: performance.now() - startedAt,
      warnings: ["Maa provider is running in mock mode for smoke validation."],
      evidence: {
        mode: "mock",
        binding: "@maaxyz/maa-node",
        nativeLoaded: false
      }
    };
  }

  try {
    const native = await loadNativeBinding();
    return {
      provider: "maa",
      status: "available",
      latencyMs: performance.now() - startedAt,
      warnings: [],
      evidence: {
        mode: "native",
        binding: "@maaxyz/maa-node",
        nativeLoaded: true,
        version: native.Global?.version ?? null,
        versionFromMacro: native.Global?.version_from_macro ?? null,
        hasWin32Controller: Boolean(native.Win32Controller),
        hasTasker: Boolean(native.Tasker),
        hasResource: Boolean(native.Resource),
        win32ScreencapMethods: {
          background: native.Win32ScreencapMethod?.Background ?? null,
          framePool: native.Win32ScreencapMethod?.FramePool ?? null,
          printWindow: native.Win32ScreencapMethod?.PrintWindow ?? null
        },
        win32InputMethods: {
          postMessage: native.Win32InputMethod?.PostMessage ?? null,
          sendMessage: native.Win32InputMethod?.SendMessage ?? null
        }
      }
    };
  } catch (error) {
    return {
      provider: "maa",
      status: "warning",
      latencyMs: performance.now() - startedAt,
      warnings: ["Maa native binding is not installed or could not be loaded."],
      evidence: {
        mode: "unavailable",
        binding: "@maaxyz/maa-node",
        nativeLoaded: false,
        errorName: error instanceof Error ? error.name : typeof error
      }
    };
  }
}

export async function resolveMaaText(query: JsonObject, env: RuntimeEnv): Promise<JsonObject> {
  const mode = await detectMode(env).catch((error) => {
    throw new MaaProviderError("provider_unavailable", "Maa OCR resolver is unavailable because the Maa provider is not loaded.", {
      binding: "@maaxyz/maa-node",
      errorName: error instanceof Error ? error.name : typeof error
    });
  });
  if (!mockEnabled(env)) {
    throw new MaaProviderError("provider_unavailable", "Native Maa OCR adapter requires a configured Maa controller profile.", {
      mode,
      controllerConfigured: Boolean(env.WINDOWS_CONTROL_MCP_MAA_CONTROLLER)
    });
  }
  if (!asString(query.text).trim()) {
    throw new MaaProviderError("validation_failed", "Maa OCR resolver requires query.text.", { query });
  }
  return maaTarget("maa-ocr", query, mode);
}

export async function resolveMaaImage(query: JsonObject, env: RuntimeEnv): Promise<JsonObject> {
  const mode = await detectMode(env).catch((error) => {
    throw new MaaProviderError("provider_unavailable", "Maa TemplateMatch resolver is unavailable because the Maa provider is not loaded.", {
      binding: "@maaxyz/maa-node",
      errorName: error instanceof Error ? error.name : typeof error
    });
  });
  if (!mockEnabled(env)) {
    throw new MaaProviderError("provider_unavailable", "Native Maa TemplateMatch adapter requires a configured Maa controller profile.", {
      mode,
      controllerConfigured: Boolean(env.WINDOWS_CONTROL_MCP_MAA_CONTROLLER)
    });
  }
  if (!asString(query.templateRef).trim() && !asString(query.templatePath).trim()) {
    throw new MaaProviderError("validation_failed", "Maa TemplateMatch resolver requires query.templateRef or query.templatePath.", { query });
  }
  return maaTarget("maa-template", query, mode);
}

export async function resolveMaaWindowRegion(query: JsonObject, env: RuntimeEnv): Promise<JsonObject> {
  if (mockEnabled(env)) {
    return maaWin32Target(query, "mock", {
      windowTitle: query.windowTitle ?? query.windowName ?? query.title ?? "mock-window",
      className: query.className ?? "mock-class",
      nativeDesktopHandle: "mock-handle"
    });
  }

  const native = await loadNativeBinding().catch((error) => {
    throw new MaaProviderError("provider_unavailable", "Maa native Win32 resolver is unavailable because the Maa provider is not loaded.", {
      binding: "@maaxyz/maa-node",
      errorName: error instanceof Error ? error.name : typeof error
    });
  });
  const window = await findNativeWindow(native, query);
  return maaWin32Target(query, "native", window);
}

export async function maaCapture(target: JsonObject, outputPath: string, env: RuntimeEnv): Promise<JsonObject> {
  if (mockEnabled(env)) {
    await writeFile(outputPath, Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/p9sAAAAASUVORK5CYII=", "base64"));
    return {
      provider: "maa",
      mode: "mock",
      captureMethod: "maa-mock-background",
      captureReliable: false,
      fallbackRequired: true,
      windowState: "visible",
      path: outputPath,
      targetId: target.targetId
    };
  }

  if (env.WINDOWS_CONTROL_MCP_MAA_NATIVE_IN_PROCESS !== "1") {
    return runIsolatedNative("capture", target, { outputPath }, env);
  }

  const native = await loadNativeBinding();
  const controller = createNativeWin32Controller(native, target);
  try {
    const connectWait = controller.post_connection().wait();
    await connectWait;
    if (!(await connectWait.succeeded)) {
      throw new MaaProviderError("provider_unavailable", "Maa native connect job failed.", {
        targetId: target.targetId
      });
    }
    const screencapWait = controller.post_screencap().wait();
    await screencapWait;
    if (!(await screencapWait.succeeded)) {
      throw new MaaProviderError("provider_unavailable", "Maa native screencap job failed.", {
        targetId: target.targetId
      });
    }
    const image = await screencapWait.get();
    if (!image) {
      throw new MaaProviderError("provider_unavailable", "Maa native screencap returned no image.", {
        targetId: target.targetId
      });
    }
    await writeFile(outputPath, Buffer.from(image));
    return {
      provider: "maa",
      mode: "native",
      captureMethod: "maa-win32-background",
      captureReliable: true,
      fallbackRequired: false,
      windowState: "visible",
      path: outputPath,
      targetId: target.targetId,
      bytes: image.byteLength
    };
  } finally {
    controller.destroy();
  }
}

export async function maaClick(target: JsonObject, env: RuntimeEnv): Promise<JsonObject> {
  const mode = await detectMode(env).catch((error) => {
    throw new MaaProviderError("provider_unavailable", "Maa low-impact click is unavailable because the Maa provider is not loaded.", {
      errorName: error instanceof Error ? error.name : typeof error
    });
  });
  if (mode === "native") {
    if (env.WINDOWS_CONTROL_MCP_MAA_NATIVE_IN_PROCESS !== "1") {
      return runIsolatedNative("click", target, {}, env);
    }
    const native = await loadNativeBinding();
    const controller = createNativeWin32Controller(native, target);
    try {
      const connectWait = controller.post_connection().wait();
      await connectWait;
      if (!(await connectWait.succeeded)) {
        throw new MaaProviderError("provider_unavailable", "Maa native connect job failed.", { targetId: target.targetId });
      }
      const point = centerOfBounds(asObject(target.bounds));
      const clickWait = controller.post_click(point.x, point.y).wait();
      await clickWait;
      if (!(await clickWait.succeeded)) {
        throw new MaaProviderError("permission_boundary", "Maa native PostMessage click was rejected by the target window.", {
          targetId: target.targetId,
          win32Message: "PostMessage",
          point
        });
      }
      return {
        route: "maa",
        mode,
        action: "click",
        targetId: target.targetId,
        pointerMoved: false,
        foregroundChanged: false,
        win32Message: "PostMessage",
        point
      };
    } finally {
      controller.destroy();
    }
  }
  return {
    route: "maa",
    mode,
    action: "click",
    targetId: target.targetId,
    pointerMoved: false,
    foregroundChanged: false,
    win32Message: "PostMessage"
  };
}

export async function maaScroll(target: JsonObject, direction: string, amount: number, env: RuntimeEnv): Promise<JsonObject> {
  const mode = await detectMode(env).catch((error) => {
    throw new MaaProviderError("provider_unavailable", "Maa low-impact scroll is unavailable because the Maa provider is not loaded.", {
      errorName: error instanceof Error ? error.name : typeof error
    });
  });
  if (mode === "native") {
    if (env.WINDOWS_CONTROL_MCP_MAA_NATIVE_IN_PROCESS !== "1") {
      return runIsolatedNative("scroll", target, { direction, amount }, env);
    }
    const native = await loadNativeBinding();
    const controller = createNativeWin32Controller(native, target);
    try {
      const connectWait = controller.post_connection().wait();
      await connectWait;
      if (!(await connectWait.succeeded)) {
        throw new MaaProviderError("provider_unavailable", "Maa native connect job failed.", { targetId: target.targetId });
      }
      const step = Math.max(1, Math.min(amount, 20)) * 120;
      const dy = direction === "up" ? step : direction === "down" ? -step : 0;
      const dx = direction === "left" ? step : direction === "right" ? -step : 0;
      const scrollWait = controller.post_scroll(dx, dy).wait();
      await scrollWait;
      if (!(await scrollWait.succeeded)) {
        throw new MaaProviderError("permission_boundary", "Maa native PostMessage scroll was rejected by the target window.", {
          targetId: target.targetId,
          win32Message: "PostMessage",
          wheelDelta: { dx, dy }
        });
      }
      return {
        route: "maa",
        mode,
        action: "scroll",
        targetId: target.targetId,
        direction,
        amount: Math.max(1, Math.min(amount, 20)),
        pointerMoved: false,
        foregroundChanged: false,
        win32Message: "PostMessage",
        wheelDelta: { dx, dy }
      };
    } finally {
      controller.destroy();
    }
  }
  return {
    route: "maa",
    mode,
    action: "scroll",
    targetId: target.targetId,
    direction,
    amount: Math.max(1, Math.min(amount, 20)),
    pointerMoved: false,
    foregroundChanged: false,
    win32Message: "PostMessage"
  };
}

export async function runMaaPipeline(args: JsonObject, env: RuntimeEnv): Promise<JsonObject> {
  const pipeline = asObject(args.pipeline);
  if (Object.keys(pipeline).length === 0) {
    throw new MaaProviderError("validation_failed", "maa.run requires a pipeline object.", { pipelineProvided: false });
  }

  const blockedActions: JsonObject[] = [];
  const actionCount = scanPipelineNode(pipeline, "pipeline", blockedActions);
  if (blockedActions.length > 0) {
    throw new MaaProviderError("validation_failed", "Maa pipeline contains high-risk actions that are blocked by policy.", {
      blockedActions,
      actionCount
    });
  }

  const execute = args.execute === true;
  if (execute && !asString(args.windowHandleHash).trim()) {
    throw new MaaProviderError("validation_failed", "Maa pipeline real execution requires windowHandleHash.", {
      execute,
      windowHandleHashProvided: false
    });
  }

  const mode = execute ? await detectMode(env) : (mockEnabled(env) ? "mock" : "dry-run");
  if (execute && !mockEnabled(env)) {
    throw new MaaProviderError("provider_unavailable", "Native Maa pipeline execution requires a configured Maa controller profile.", {
      mode,
      controllerConfigured: Boolean(env.WINDOWS_CONTROL_MCP_MAA_CONTROLLER)
    });
  }

  return {
    mode,
    dryRun: !execute,
    execute,
    scanned: true,
    actionCount,
    blockedActions,
    windowHandleHash: args.windowHandleHash ?? null,
    execution: execute ? "mock-executed" : "skipped"
  };
}
