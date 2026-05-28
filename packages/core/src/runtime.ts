import os from "node:os";
import { randomUUID } from "node:crypto";
import { mkdir, stat } from "node:fs/promises";
import { join } from "node:path";
import {
  maaClick,
  maaCapture,
  MaaProviderError,
  maaHealth,
  maaScroll,
  resolveMaaImage,
  resolveMaaText,
  resolveMaaWindowRegion,
  runMaaPipeline
} from "@windows-control-mcp/maa-provider";

import {
  hostClipboardGet,
  HostExecProbeError,
  hostScreenshotCapture,
  hostUiaFind,
  hostUiaInvoke,
  hostUiaScroll,
  hostWindowActive,
  hostWindowList,
  isHostExecProbeAvailable,
  shutdownHostTransport
} from "./host-exec-probe.js";
import { domClick, domFind, domHealth, domScroll } from "./dom-provider.js";
import { activeWindow, captureDesktopScreenshot, isWindows, listWindows, readClipboard, writeClipboard } from "./windows-probe.js";
import { createAdminRequest, runArgvOnly } from "./optional-actions.js";
import { failure, nowMs, success } from "./result.js";
import {
  DEFAULT_TOOL_NAMES,
  HIDDEN_TOOL_NAMES,
  TOOL_BY_NAME,
  listCapabilityStates,
  listVisibleToolDefinitions,
  isToolEnabled,
  isTrustedFullAuto
} from "./tool-catalog.js";
import type { JsonObject, ProviderStatus, RuntimeEnv, ToolDefinition, ToolResult } from "./types.js";

type Session = {
  id: string;
  createdAt: number;
  expiresAt: number;
  cursor: number;
  events: JsonObject[];
  hints: JsonObject;
  windowSummary: JsonObject[];
};

const DEFAULT_TTL_MS = 300_000;
const MAX_TTL_MS = 1_800_000;
const SCREENSHOT_MIN_INTERVAL_MS = 1000;
const WORKFLOW_MAX_STEPS = 20;
const WORKFLOW_ALLOWLIST = new Set([
  ...DEFAULT_TOOL_NAMES,
  "clipboard.set",
  "action.setValue",
  "action.select",
  "dom.find",
  "exec.run",
  "admin.request",
  "maa.run"
]);

const unknownTool: ToolDefinition = {
  name: "unknown",
  title: "Unknown",
  description: "Unknown tool",
  capability: "unknown",
  provider: "core",
  risk: "read",
  defaultVisible: false,
  inputSchema: { type: "object" }
};

function asObject(value: unknown): JsonObject {
  return value && typeof value === "object" && !Array.isArray(value) ? value as JsonObject : {};
}

function asNumber(value: unknown, fallback: number): number {
  return typeof value === "number" && Number.isFinite(value) ? value : fallback;
}

function asString(value: unknown, fallback = ""): string {
  return typeof value === "string" ? value : fallback;
}

function asStringArray(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : [];
}

function includesImpact(args: JsonObject, impact: string): boolean {
  return asStringArray(args.expectedImpact).includes(impact);
}

function isIntrusive(tool: ToolDefinition): boolean {
  return tool.risk === "intrusive" || tool.risk === "exec" || tool.risk === "admin" || tool.risk === "workflow";
}

function fullAutoReason(tool: ToolDefinition): string {
  return `trusted full-auto profile: ${tool.name}`;
}

function runtimeDir(env: RuntimeEnv): string {
  return env.WINDOWS_CONTROL_MCP_RUNTIME_DIR
    ?? join(env.LOCALAPPDATA ?? process.cwd(), "WindowsControlMcp");
}

export class WindowsControlRuntime {
  private readonly sessions = new Map<string, Session>();
  private readonly resolvedTargets = new Map<string, JsonObject>();
  private lastScreenshotAt = 0;

  constructor(private readonly env: RuntimeEnv = process.env) {}

  async dispose(): Promise<void> {
    await shutdownHostTransport(this.env);
  }

  listTools(): ToolDefinition[] {
    return listVisibleToolDefinitions(this.env);
  }

  async runTool(name: string, rawArgs: unknown = {}): Promise<ToolResult> {
    const startedAt = nowMs();
    const tool = TOOL_BY_NAME.get(name);
    const args = asObject(rawArgs);

    if (!tool) {
      return failure(unknownTool, startedAt, "validation_failed", `Unknown tool: ${name}`, "Use capabilities.list or tools/list to inspect supported tools.", {
        recoverable: false,
        evidence: { name }
      });
    }

    if (!isToolEnabled(tool, this.env)) {
      return failure(tool, startedAt, "capability_disabled", `${tool.name} is hidden because ${tool.capability} is disabled.`, `Set ${tool.enableEnv}=1 only for a trusted profile, then retry.`, {
        evidence: { enableEnv: tool.enableEnv, defaultVisible: tool.defaultVisible }
      });
    }

    const trustedFullAuto = isTrustedFullAuto(this.env);

    if (isIntrusive(tool) && !trustedFullAuto && args.acknowledgeIntrusive !== true) {
      return failure(tool, startedAt, "intrusive_ack_required", `${tool.name} requires acknowledgeIntrusive=true.`, "Provide acknowledgeIntrusive=true, reason, and expectedImpact after reviewing the risk.", {
        evidence: { risk: tool.risk }
      });
    }

    if (isIntrusive(tool) && !trustedFullAuto && asString(args.reason).trim().length === 0) {
      return failure(tool, startedAt, "intrusive_ack_required", `${tool.name} requires a reason.`, "Provide a concise reason for the intrusive or high-risk operation.", {
        evidence: { risk: tool.risk }
      });
    }

    try {
      switch (name) {
        case "health":
          return this.health(tool, startedAt);
        case "capabilities.list":
          return this.capabilities(tool, startedAt, args);
        case "provider.health":
          return this.providerHealth(tool, startedAt, args);
        case "observe.start":
          return this.observeStart(tool, startedAt, args);
        case "observe.snapshot":
          return this.observeSnapshot(tool, startedAt, args);
        case "observe.events":
          return this.observeEvents(tool, startedAt, args);
        case "observe.stop":
          return this.observeStop(tool, startedAt, args);
        case "target.resolve":
          return this.targetResolve(tool, startedAt, args);
        case "target.preview":
          return this.targetPreview(tool, startedAt, args);
        case "action.click":
          return this.actionClick(tool, startedAt, args);
        case "action.scroll":
          return this.actionScroll(tool, startedAt, args);
        case "screenshot.capture":
          return this.screenshotCapture(tool, startedAt, args);
        case "window.list":
          return this.windowList(tool, startedAt, args);
        case "window.active":
          return this.windowActive(tool, startedAt);
        case "clipboard.get":
          return this.clipboardGet(tool, startedAt, args);
        case "clipboard.set":
          return this.clipboardSet(tool, startedAt, args);
        case "dom.find":
          return this.domFindTool(tool, startedAt, args);
        case "action.setValue":
        case "action.select":
          return this.optionalNotImplemented(tool, startedAt, "Optional semantic actions require the UIA or DOM provider route.");
        case "window.focus":
        case "window.restore":
        case "input.type":
        case "input.key":
        case "pointer.move":
        case "pointer.click":
          return this.intrusiveBlocked(tool, startedAt, args);
        case "admin.request":
          return this.adminRequest(tool, startedAt, args);
        case "exec.run":
          return this.execRun(tool, startedAt, args);
        case "workflow.run":
          return this.workflowRun(tool, startedAt, args);
        case "maa.run":
          return this.maaRun(tool, startedAt, args);
        default:
          return failure(tool, startedAt, "validation_failed", `No handler registered for ${name}.`, "Check the tool catalog and implementation.", {
            recoverable: false
          });
      }
    } catch (error) {
      return failure(tool, startedAt, "provider_unavailable", error instanceof Error ? error.message : String(error), "Check provider.health for diagnostics.", {
        evidence: { errorName: error instanceof Error ? error.name : typeof error }
      });
    }
  }

  private health(tool: ToolDefinition, startedAt: number): ToolResult {
    const visibleTools = this.listTools().map((item) => item.name);
    return success(tool, startedAt, {
      name: "windows-control-mcp",
      version: "0.1.0",
      pid: process.pid,
      platform: process.platform,
      arch: process.arch,
      node: process.version,
      hostname: os.hostname(),
      defaultTools: [...DEFAULT_TOOL_NAMES],
      visibleTools,
      hiddenTools: [...HIDDEN_TOOL_NAMES],
      trustedFullAuto: isTrustedFullAuto(this.env),
      agentAutoStart: false,
      heavyProvidersStarted: false
    }, {
      evidence: {
        cwd: process.cwd(),
        policy: isTrustedFullAuto(this.env)
          ? "Trusted full-auto profile is enabled; optional tools are visible and per-call acknowledgement is waived."
          : "MCP adapter does not auto-start the agent or native providers."
      }
    });
  }

  private capabilities(tool: ToolDefinition, startedAt: number, args: JsonObject): ToolResult {
    const includeHidden = args.includeHidden === true;
    const visibleTools = this.listTools().map((item) => item.name);
    const tools = includeHidden ? [...DEFAULT_TOOL_NAMES, ...HIDDEN_TOOL_NAMES] : visibleTools;
    return success(tool, startedAt, {
      tools,
      defaultTools: [...DEFAULT_TOOL_NAMES],
      hiddenTools: includeHidden ? [...HIDDEN_TOOL_NAMES] : [],
      capabilities: listCapabilityStates(this.env)
    }, {
      evidence: {
        trustedFullAuto: isTrustedFullAuto(this.env),
        enabledOptionalTools: this.listTools().filter((item) => !item.defaultVisible).map((item) => item.name)
      }
    });
  }

  private async providerHealth(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const requested = new Set(asStringArray(args.providers));
    const include = (name: string) => requested.size === 0 || requested.has(name);
    const domStatus = await this.domProviderStatus();
    const maaStatus = await this.maaProviderStatus();
    const statuses: ProviderStatus[] = [
      {
        provider: "core",
        status: "available",
        latencyMs: 0,
        warnings: [],
        evidence: { pid: process.pid, adapterOnly: true }
      },
      {
        provider: "powershell-probe",
        status: isWindows() ? "available" : "unavailable",
        latencyMs: 0,
        warnings: isWindows() ? [] : ["PowerShell Windows probes require win32 platform."],
        evidence: { platform: process.platform }
      },
      {
        provider: "agent",
        status: "disabled",
        latencyMs: 0,
        warnings: ["MCP adapter does not auto-start the agent."],
        evidence: { port: Number(this.env.WINDOWS_CONTROL_MCP_AGENT_PORT ?? 43127) }
      },
      {
        provider: "windows-host",
        status: isHostExecProbeAvailable(this.env) ? "available" : "warning",
        latencyMs: 0,
        warnings: isHostExecProbeAvailable(this.env)
          ? ["Native .NET host exec-probe is available; named-pipe server mode is implemented and smoke-tested."]
          : ["Native .NET host exec-probe is not built; using lightweight probes where possible."],
        evidence: { transport: this.env.WINDOWS_CONTROL_MCP_HOST_TRANSPORT ?? "named-pipe" }
      },
      maaStatus,
      domStatus
    ];

    return success(tool, startedAt, {
      providers: statuses.filter((status) => include(status.provider))
    }, {
      warnings: statuses.flatMap((status) => status.warnings),
      evidence: { requested: [...requested] }
    });
  }

  private async observeStart(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const ttlMs = Math.max(1000, Math.min(asNumber(args.ttlMs, DEFAULT_TTL_MS), MAX_TTL_MS));
    const sessionId = `obs_${randomUUID()}`;
    const includeWindowSummary = args.includeWindowSummary !== false;
    const windowSummary = includeWindowSummary ? await this.safeWindowSummary(20) : [];
    const session: Session = {
      id: sessionId,
      createdAt: nowMs(),
      expiresAt: nowMs() + ttlMs,
      cursor: 0,
      events: [],
      hints: asObject(args.hints),
      windowSummary
    };
    this.sessions.set(sessionId, session);

    return success(tool, startedAt, {
      sessionId,
      ttlMs,
      expiresAt: new Date(session.expiresAt).toISOString(),
      providerState: "lightweight",
      initialWindowSummary: windowSummary,
      budget: {
        screenshotsStarted: 0,
        fullUiaScansStarted: 0,
        ocrJobsStarted: 0
      }
    }, {
      evidence: {
        policy: "No screenshot, OCR, or full UIA scan was started."
      }
    });
  }

  private observeSnapshot(tool: ToolDefinition, startedAt: number, args: JsonObject): ToolResult {
    const session = this.getLiveSession(asString(args.sessionId));
    if (!session) {
      return failure(tool, startedAt, "target_not_found", "Observation session was not found or expired.", "Call observe.start to create a fresh session.");
    }
    return success(tool, startedAt, {
      sessionId: session.id,
      createdAt: new Date(session.createdAt).toISOString(),
      expiresAt: new Date(session.expiresAt).toISOString(),
      knownWindows: session.windowSummary,
      eventCursor: session.cursor,
      budgetUsage: {
        eventsBuffered: session.events.length,
        screenshotsStarted: 0,
        fullUiaScansStarted: 0,
        ocrJobsStarted: 0
      }
    }, {
      stalenessMs: nowMs() - session.createdAt,
      evidence: { cacheOnly: true }
    });
  }

  private observeEvents(tool: ToolDefinition, startedAt: number, args: JsonObject): ToolResult {
    const session = this.getLiveSession(asString(args.sessionId));
    if (!session) {
      return failure(tool, startedAt, "target_not_found", "Observation session was not found or expired.", "Call observe.start to create a fresh session.");
    }
    const cursor = Math.max(0, asNumber(args.cursor, 0));
    const limit = Math.max(1, Math.min(asNumber(args.limit, 25), 100));
    const events = session.events.slice(cursor, cursor + limit);
    return success(tool, startedAt, {
      sessionId: session.id,
      cursor,
      nextCursor: Math.min(session.events.length, cursor + events.length),
      events,
      bounded: true
    }, {
      evidence: { bufferSize: session.events.length }
    });
  }

  private observeStop(tool: ToolDefinition, startedAt: number, args: JsonObject): ToolResult {
    const sessionId = asString(args.sessionId);
    const existed = this.sessions.delete(sessionId);
    return success(tool, startedAt, {
      sessionId,
      stopped: existed
    }, {
      evidence: { releasedBuffers: existed }
    });
  }

  private async targetResolve(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const kind = asString(args.kind);
    const query = asObject(args.query);

    if (kind === "point") {
      const x = asNumber(query.x, Number.NaN);
      const y = asNumber(query.y, Number.NaN);
      const guard = asObject(args.guardBounds);
      const left = asNumber(guard.left, Number.NaN);
      const top = asNumber(guard.top, Number.NaN);
      const width = asNumber(guard.width, Number.NaN);
      const height = asNumber(guard.height, Number.NaN);
      if (![x, y, left, top, width, height].every(Number.isFinite)) {
        return failure(tool, startedAt, "validation_failed", "Point targets require query.x/query.y and guardBounds.", "Provide explicit point coordinates and a guardBounds rectangle.");
      }
      const inside = x >= left && y >= top && x <= left + width && y <= top + height;
      if (!inside) {
        return failure(tool, startedAt, "validation_failed", "Point target is outside guardBounds.", "Choose a point inside the guarded target bounds.");
      }
      const targetId = `point:${Math.round(x)}:${Math.round(y)}:${randomUUID()}`;
      return success(tool, startedAt, {
        targetId,
        route: "guarded-point",
        bounds: { left: x, top: y, width: 1, height: 1 },
        confidence: 1,
        stalenessMs: 0,
        revalidationToken: randomUUID(),
        actionEligible: false,
        targetWindowEvidence: { captureReliable: false, reason: "Coordinate targets require intrusive pointer capability for action." }
      }, {
        provider: "point-guard",
        evidence: { guardBounds: guard }
      });
    }

    if (kind === "window-region") {
      const bounds = asObject(args.bounds);
      for (const field of ["left", "top", "width", "height"]) {
        if (!Number.isFinite(asNumber(bounds[field], Number.NaN))) {
          return failure(tool, startedAt, "validation_failed", "window-region targets require bounds.", "Provide left, top, width, and height.");
        }
      }
      if (args.provider === "maa" || query.provider === "maa" || query.windowTitle || query.windowName || query.title || query.className) {
        try {
          const target = await resolveMaaWindowRegion({ ...query, bounds }, this.env);
          this.rememberTarget(target);
          return success(tool, startedAt, {
            targetId: target.targetId,
            route: target.route,
            bounds: target.bounds ?? bounds,
            confidence: target.confidence ?? 1,
            stalenessMs: target.stalenessMs ?? 0,
            revalidationToken: randomUUID(),
            actionEligible: this.env.WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION === "1",
            targetWindowEvidence: {
              captureReliable: target.captureReliable === true,
              provider: "maa",
              windowTitle: target.windowTitle ?? null,
              className: target.className ?? null
            },
            maa: {
              route: target.route,
              mode: target.mode,
              windowTitle: target.windowTitle ?? null,
              className: target.className ?? null
            }
          }, {
            provider: "maa",
            evidence: {
              route: target.route,
              mode: target.mode ?? "unknown",
              rawHandleRedacted: true
            }
          });
        } catch (error) {
          const code = error instanceof MaaProviderError && this.isToolErrorCode(error.code)
            ? error.code
            : "provider_unavailable";
          return failure(tool, startedAt, code, error instanceof Error ? error.message : String(error), "Use a current window title/className, enable Maa mock for smoke, or fall back to a preview-only region target.", {
            provider: "maa",
            evidence: error instanceof MaaProviderError ? { rawHandleRedacted: true, ...error.evidence } : { rawHandleRedacted: true }
          });
        }
      }
      const targetId = `region:${randomUUID()}`;
      return success(tool, startedAt, {
        targetId,
        route: "window-region",
        bounds,
        confidence: 1,
        stalenessMs: 0,
        revalidationToken: randomUUID(),
        actionEligible: false,
        targetWindowEvidence: { captureReliable: false, reason: "Region targets are preview-only unless a semantic provider revalidates them." }
      }, {
        provider: "region-guard",
        evidence: { bounds }
      });
    }

    if (kind === "dom") {
      if (this.env.WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER !== "1") {
        return failure(tool, startedAt, "provider_unavailable", "DOM provider is disabled.", "Set WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER=1 and WINDOWS_CONTROL_MCP_CDP_ENDPOINT for a trusted profile.", {
          provider: "dom",
          evidence: { query }
        });
      }
      try {
        const target = await domFind(this.env, query);
        this.rememberTarget(target);
        return success(tool, startedAt, {
          targetId: target.targetId,
          route: "dom",
          bounds: target.bounds ?? null,
          confidence: 0.95,
          stalenessMs: 0,
          revalidationToken: randomUUID(),
          actionEligible: true,
          targetWindowEvidence: {
            captureReliable: true,
            provider: "dom",
            page: target.page
          },
          dom: target
        }, {
          provider: "dom",
          evidence: { query, endpointConfigured: true }
        });
      } catch (error) {
        return failure(tool, startedAt, "target_not_found", error instanceof Error ? error.message : String(error), "Check provider.health for DOM/CDP status, then refine selector/text/role.", {
          provider: "dom",
          evidence: { query }
        });
      }
    }

    if (kind === "uia") {
      if (!this.hasUiaSelector(query)) {
        return failure(tool, startedAt, "validation_failed", "UIA targets require name, automationId, controlType, or className.", "Provide a bounded UIA selector; use windowHandleHash only to scope an otherwise specific query.", {
          provider: "windows-host",
          evidence: { query }
        });
      }
      try {
        const host = await hostUiaFind(query, asNumber(args.timeoutMs, 800), this.env);
        const target = this.normalizeUiaTarget(asObject(host.target), query);
        this.rememberTarget(target);
        return success(tool, startedAt, {
          targetId: target.targetId,
          route: "uia",
          bounds: target.bounds ?? null,
          confidence: 0.9,
          stalenessMs: 0,
          revalidationToken: randomUUID(),
          actionEligible: this.uiaClickEligible(target),
          targetWindowEvidence: {
            captureReliable: true,
            provider: "windows-host",
            windowHandleHash: target.windowHandleHash ?? query.windowHandleHash ?? null
          },
          uia: target
        }, {
          provider: "windows-host",
          evidence: {
            route: "uia",
            mode: host.mode ?? "exec-probe",
            latencyMs: host.latencyMs ?? null,
            query
          }
        });
      } catch (error) {
        const code = error instanceof HostExecProbeError && this.isToolErrorCode(error.code)
          ? error.code
          : "provider_unavailable";
        return failure(tool, startedAt, code, error instanceof Error ? error.message : String(error), "Check provider.health for Windows Host status, then refine name/automationId/controlType/className.", {
          provider: "windows-host",
          evidence: { query }
        });
      }
    }

    if (kind === "text" || kind === "image") {
      try {
        const target = kind === "text"
          ? await resolveMaaText(query, this.env)
          : await resolveMaaImage(query, this.env);
        this.rememberTarget(target);
        return success(tool, startedAt, {
          targetId: target.targetId,
          route: target.route,
          bounds: target.bounds ?? null,
          confidence: target.confidence ?? 0.8,
          stalenessMs: target.stalenessMs ?? 0,
          revalidationToken: randomUUID(),
          actionEligible: this.env.WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION === "1",
          targetWindowEvidence: {
            captureReliable: target.captureReliable === true,
            provider: "maa",
            windowHandleHash: target.windowHandleHash ?? query.windowHandleHash ?? null
          },
          maa: target
        }, {
          provider: "maa",
          evidence: {
            route: target.route,
            mode: target.mode ?? "unknown",
            query
          }
        });
      } catch (error) {
        const code = error instanceof MaaProviderError && this.isToolErrorCode(error.code)
          ? error.code
          : "provider_unavailable";
        return failure(tool, startedAt, code, error instanceof Error ? error.message : String(error), "Install/enable Maa provider, configure a Maa controller, or use WINDOWS_CONTROL_MCP_MAA_MOCK=1 for smoke validation.", {
          provider: "maa",
          evidence: error instanceof MaaProviderError ? { query, ...error.evidence } : { query }
        });
      }
    }

    return failure(tool, startedAt, "validation_failed", `Unsupported target kind: ${kind}`, "Use kind uia, dom, text, image, window-region, or point.");
  }

  private targetPreview(tool: ToolDefinition, startedAt: number, args: JsonObject): ToolResult {
    const targetId = asString(args.targetId);
    if (targetId.startsWith("dom:")) {
      const target = this.resolvedTargets.get(targetId);
      if (!target) {
        return failure(tool, startedAt, "stale_target", "DOM target preview requires a current resolved target id.", "Call target.resolve kind=dom immediately before target.preview.");
      }
      return success(tool, startedAt, {
        targetId,
        bounds: target.bounds ?? null,
        screenshotArtifactRef: null,
        providerEvidence: { captureReliable: true, captureMethod: "dom", previewOnly: true, page: target.page ?? null }
      }, {
        provider: "dom",
        evidence: { includeScreenshot: args.includeScreenshot === true }
      });
    }
    if (targetId.startsWith("uia:")) {
      const target = this.resolvedTargets.get(targetId);
      if (!target) {
        return failure(tool, startedAt, "stale_target", "UIA target preview requires a current resolved target id.", "Call target.resolve kind=uia immediately before target.preview.");
      }
      return success(tool, startedAt, {
        targetId,
        bounds: target.bounds ?? null,
        screenshotArtifactRef: null,
        providerEvidence: {
          captureReliable: true,
          captureMethod: "uia",
          previewOnly: true,
          supportedPatterns: target.supportedPatterns ?? []
        }
      }, {
        provider: "windows-host",
        evidence: { includeScreenshot: args.includeScreenshot === true }
      });
    }
    if (targetId.startsWith("maa:")) {
      const target = this.resolvedTargets.get(targetId);
      if (!target) {
        return failure(tool, startedAt, "stale_target", "Maa target preview requires a current resolved target id.", "Call target.resolve with a Maa-routed target immediately before target.preview.");
      }
      return success(tool, startedAt, {
        targetId,
        bounds: target.bounds ?? null,
        screenshotArtifactRef: null,
        providerEvidence: {
          captureReliable: target.captureReliable === true,
          captureMethod: target.route ?? "maa",
          previewOnly: true,
          mode: target.mode ?? "unknown",
          rawHandleRedacted: true
        }
      }, {
        provider: "maa",
        evidence: { includeScreenshot: args.includeScreenshot === true, rawHandleRedacted: true }
      });
    }
    if (targetId.startsWith("point:")) {
      const [, x, y] = targetId.split(":");
      return success(tool, startedAt, {
        targetId,
        bounds: { left: Number(x), top: Number(y), width: 1, height: 1 },
        screenshotArtifactRef: null,
        providerEvidence: { captureReliable: false, captureMethod: "none", previewOnly: true }
      }, {
        provider: "point-guard",
        evidence: { includeScreenshot: args.includeScreenshot === true }
      });
    }
    if (targetId.startsWith("region:")) {
      return success(tool, startedAt, {
        targetId,
        bounds: null,
        screenshotArtifactRef: null,
        providerEvidence: { captureReliable: false, captureMethod: "none", previewOnly: true }
      }, {
        provider: "region-guard"
      });
    }
    return failure(tool, startedAt, "target_not_found", "Target preview requires a current resolved target id.", "Call target.resolve immediately before target.preview.");
  }

  private async actionClick(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const targetId = asString(args.targetId);
    if (targetId.startsWith("dom:")) {
      const target = this.resolvedTargets.get(targetId);
      if (!target) {
        return failure(tool, startedAt, "stale_target", "DOM click target was not found in the runtime cache.", "Call target.resolve kind=dom immediately before action.click.", {
          provider: "dom",
          evidence: { targetId }
        });
      }
      try {
        const action = await domClick(this.env, target);
        return success(tool, startedAt, {
          action,
          route: "dom",
          targetId
        }, {
          provider: "dom",
          evidence: { targetId, pointerMoved: false, foregroundChanged: false }
        });
      } catch (error) {
        return failure(tool, startedAt, "provider_unavailable", error instanceof Error ? error.message : String(error), "Check DOM provider health and re-resolve the target before retrying.", {
          provider: "dom",
          evidence: { targetId }
        });
      }
    }
    if (targetId.startsWith("uia:")) {
      const target = this.resolvedTargets.get(targetId);
      if (!target) {
        return failure(tool, startedAt, "stale_target", "UIA click target was not found in the runtime cache.", "Call target.resolve kind=uia immediately before action.click.", {
          provider: "windows-host",
          evidence: { targetId }
        });
      }
      try {
        const action = await hostUiaInvoke(asObject(target.query), asNumber(args.timeoutMs, 800), this.env);
        return success(tool, startedAt, {
          action,
          route: "uia",
          targetId
        }, {
          provider: "windows-host",
          evidence: {
            targetId,
            pattern: action.pattern ?? null,
            pointerMoved: false,
            foregroundChanged: false
          }
        });
      } catch (error) {
        const code = error instanceof HostExecProbeError && this.isToolErrorCode(error.code)
          ? error.code
          : "provider_unavailable";
        return failure(tool, startedAt, code, error instanceof Error ? error.message : String(error), "Re-resolve the UIA target and retry, or use an explicit fallback when only intrusive input remains.", {
          provider: "windows-host",
          evidence: { targetId }
        });
      }
    }
    if (targetId.startsWith("maa:")) {
      const target = this.resolvedTargets.get(targetId);
      if (!target) {
        return failure(tool, startedAt, "stale_target", "Maa click target was not found in the runtime cache.", "Call target.resolve kind=text or kind=image immediately before action.click.", {
          provider: "maa",
          evidence: { targetId }
        });
      }
      if (this.env.WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION !== "1") {
        return failure(tool, startedAt, "capability_disabled", "Maa low-impact action route is disabled.", "Set WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION=1 only for a trusted profile, then retry.", {
          provider: "maa",
          evidence: { targetId, enableEnv: "WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION" }
        });
      }
      try {
        const action = await maaClick(target, this.env);
        return success(tool, startedAt, {
          action,
          route: "maa",
          targetId
        }, {
          provider: "maa",
          evidence: { targetId, pointerMoved: false, foregroundChanged: false, mode: action.mode ?? "unknown" }
        });
      } catch (error) {
        const code = error instanceof MaaProviderError && this.isToolErrorCode(error.code)
          ? error.code
          : "provider_unavailable";
        return failure(tool, startedAt, code, error instanceof Error ? error.message : String(error), "Check Maa provider health and re-resolve the target before retrying.", {
          provider: "maa",
          evidence: error instanceof MaaProviderError ? { targetId, ...error.evidence } : { targetId }
        });
      }
    }
    if (targetId.startsWith("point:") || targetId.startsWith("region:")) {
      return failure(tool, startedAt, "intrusive_fallback_required", "This target can only be clicked through an intrusive pointer fallback.", "Use a UIA/DOM semantic target, or explicitly enable pointer fallback in a trusted profile.", {
        provider: "action-router",
        evidence: { targetId, pointerMoved: false }
      });
    }
    return failure(tool, startedAt, "provider_unavailable", "No low-impact click provider is available for this target.", "Resolve a UIA or DOM target with an available provider.", {
      evidence: { targetId }
    });
  }

  private async actionScroll(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const targetId = asString(args.targetId);
    if (targetId.startsWith("dom:")) {
      const target = this.resolvedTargets.get(targetId);
      if (!target) {
        return failure(tool, startedAt, "stale_target", "DOM scroll target was not found in the runtime cache.", "Call target.resolve kind=dom immediately before action.scroll.", {
          provider: "dom",
          evidence: { targetId }
        });
      }
      try {
        const action = await domScroll(this.env, target, asString(args.direction, "down"), asNumber(args.amount, 3));
        return success(tool, startedAt, {
          action,
          route: "dom",
          targetId
        }, {
          provider: "dom",
          evidence: { targetId, direction: args.direction, pointerMoved: false, foregroundChanged: false }
        });
      } catch (error) {
        return failure(tool, startedAt, "provider_unavailable", error instanceof Error ? error.message : String(error), "Check DOM provider health and re-resolve the target before retrying.", {
          provider: "dom",
          evidence: { targetId, direction: args.direction }
        });
      }
    }
    if (targetId.startsWith("uia:")) {
      const target = this.resolvedTargets.get(targetId);
      if (!target) {
        return failure(tool, startedAt, "stale_target", "UIA scroll target was not found in the runtime cache.", "Call target.resolve kind=uia immediately before action.scroll.", {
          provider: "windows-host",
          evidence: { targetId }
        });
      }
      try {
        const action = await hostUiaScroll(asObject(target.query), asString(args.direction, "down"), asNumber(args.amount, 3), asNumber(args.timeoutMs, 800), this.env);
        return success(tool, startedAt, {
          action,
          route: "uia",
          targetId
        }, {
          provider: "windows-host",
          evidence: {
            targetId,
            direction: args.direction,
            pattern: action.pattern ?? null,
            pointerMoved: false,
            foregroundChanged: false
          }
        });
      } catch (error) {
        const code = error instanceof HostExecProbeError && this.isToolErrorCode(error.code)
          ? error.code
          : "provider_unavailable";
        return failure(tool, startedAt, code, error instanceof Error ? error.message : String(error), "Re-resolve a UIA ScrollPattern target, or explicitly enable an intrusive wheel fallback in a trusted profile.", {
          provider: "windows-host",
          evidence: { targetId, direction: args.direction }
        });
      }
    }
    if (targetId.startsWith("maa:")) {
      const target = this.resolvedTargets.get(targetId);
      if (!target) {
        return failure(tool, startedAt, "stale_target", "Maa scroll target was not found in the runtime cache.", "Call target.resolve kind=text or kind=image immediately before action.scroll.", {
          provider: "maa",
          evidence: { targetId }
        });
      }
      if (this.env.WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION !== "1") {
        return failure(tool, startedAt, "capability_disabled", "Maa low-impact action route is disabled.", "Set WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION=1 only for a trusted profile, then retry.", {
          provider: "maa",
          evidence: { targetId, enableEnv: "WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION" }
        });
      }
      try {
        const action = await maaScroll(target, asString(args.direction, "down"), asNumber(args.amount, 3), this.env);
        return success(tool, startedAt, {
          action,
          route: "maa",
          targetId
        }, {
          provider: "maa",
          evidence: {
            targetId,
            direction: args.direction,
            pointerMoved: false,
            foregroundChanged: false,
            mode: action.mode ?? "unknown"
          }
        });
      } catch (error) {
        const code = error instanceof MaaProviderError && this.isToolErrorCode(error.code)
          ? error.code
          : "provider_unavailable";
        return failure(tool, startedAt, code, error instanceof Error ? error.message : String(error), "Check Maa provider health and re-resolve the target before retrying.", {
          provider: "maa",
          evidence: error instanceof MaaProviderError ? { targetId, ...error.evidence } : { targetId, direction: args.direction }
        });
      }
    }
    return failure(tool, startedAt, "intrusive_fallback_required", "No low-impact scroll provider is available for this target in the lightweight runtime.", "Use UIA ScrollPattern, DOM scroll, or explicitly enable intrusive wheel fallback in a trusted profile.", {
      evidence: { targetId, direction: args.direction, pointerMoved: false }
    });
  }

  private async screenshotCapture(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const now = nowMs();
    const elapsed = now - this.lastScreenshotAt;
    if (elapsed < SCREENSHOT_MIN_INTERVAL_MS) {
      return failure(tool, startedAt, "budget_exceeded", "Screenshot capture is throttled to at least 1000 ms between captures.", "Wait before retrying, or reuse the previous artifact.", {
        evidence: { minIntervalMs: SCREENSHOT_MIN_INTERVAL_MS, elapsedMs: elapsed }
      });
    }
    this.lastScreenshotAt = now;

    if (!isWindows()) {
      return failure(tool, startedAt, "provider_unavailable", "Screenshot capture requires Windows in the lightweight runtime.", "Run this tool on Windows or enable a DOM/Maa screenshot provider.", {
        provider: "capture-router",
        evidence: {
          targetId: args.targetId ?? null,
          windowHandleHash: args.windowHandleHash ?? null,
          windowState: "unknown",
          captureMethod: "none",
          captureReliable: false,
          artifactRef: null,
          providerEvidence: { platform: process.platform },
          fallbackRequired: true
        }
      });
    }

    const artifactId = `screenshot_${randomUUID()}`;
    const artifactDir = join(runtimeDir(this.env), "artifacts");
    await mkdir(artifactDir, { recursive: true });
    const artifactPath = join(artifactDir, `${artifactId}.png`);

    try {
      const capture = await this.captureWithBestProvider(artifactPath, asString(args.windowHandleHash), asString(args.targetId));
      const file = await stat(artifactPath);
      const provider = String(capture.provider ?? "windows-host");
      const captureMethod = String(capture.captureMethod ?? "desktop-copy-from-screen");
      const captureReliable = capture.captureReliable === true;
      const fallbackRequired = capture.fallbackRequired === true || !captureReliable;
      return success(tool, startedAt, {
        artifactRef: `wcm-artifact://${artifactId}`,
        artifactPath,
        bytes: file.size,
        windowState: capture.windowState ?? "visible",
        captureMethod,
        captureReliable,
        stalenessMs: 0,
        fallbackRequired,
        providerEvidence: {
          provider,
          mode: capture.mode ?? "exec-probe",
          bounds: {
            left: capture.left,
            top: capture.top,
            width: capture.width,
            height: capture.height
          },
          windowHandleHash: capture.windowHandleHash ?? args.windowHandleHash ?? null,
          targetId: args.targetId ?? null,
          fallbackRequired
        }
      }, {
        provider,
        evidence: {
          artifactRef: `wcm-artifact://${artifactId}`,
          artifactPath,
          captureReliable,
          captureMethod,
          windowState: capture.windowState ?? "visible",
          fallbackRequired
        }
      });
    } catch (error) {
      const code = error instanceof HostExecProbeError && this.isToolErrorCode(error.code)
        ? error.code
        : error instanceof MaaProviderError && this.isToolErrorCode(error.code)
          ? error.code
          : "provider_unavailable";
      return failure(tool, startedAt, code, error instanceof Error ? error.message : String(error), "Start the native host, DOM, or Maa provider for an alternate screenshot path.", {
        provider: error instanceof MaaProviderError ? "maa" : "capture-router",
        evidence: {
          artifactPath,
          windowState: "unknown",
          captureMethod: "desktop-copy-from-screen",
          captureReliable: false,
          fallbackRequired: true,
          ...(error instanceof MaaProviderError ? error.evidence : {})
        }
      });
    }
  }

  private async windowList(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const limit = asNumber(args.limit, 50);
    const includeUntitled = args.includeUntitled === true;
    try {
      const host = await hostWindowList(limit, includeUntitled, this.env);
      return success(tool, startedAt, {
        windows: Array.isArray(host.windows) ? host.windows : [],
        count: host.count ?? 0,
        limitedTo: Math.max(1, Math.min(limit, 200))
      }, {
        provider: "windows-host",
        evidence: { rawHandlesRedacted: true, boundsProvider: "windows-host", mode: host.mode ?? "exec-probe" }
      });
    } catch {
      // Keep default tools useful before the .NET host is built.
    }
    const windows = await listWindows(limit, includeUntitled);
    return success(tool, startedAt, {
      windows,
      count: windows.length,
      limitedTo: Math.max(1, Math.min(limit, 200))
    }, {
      provider: "powershell-probe",
      evidence: { rawHandlesRedacted: true, boundsProvider: "not-yet-started" }
    });
  }

  private async windowActive(tool: ToolDefinition, startedAt: number): Promise<ToolResult> {
    try {
      const host = await hostWindowActive(this.env);
      return success(tool, startedAt, {
        active: host.active ?? null,
        lastInputAgeMs: host.lastInputAgeMs ?? null,
        permissionBoundary: host.permissionBoundary ?? "unknown"
      }, {
        provider: "windows-host",
        evidence: { rawHandleRedacted: true, mode: host.mode ?? "exec-probe" }
      });
    } catch {
      // Fall back to PowerShell if the host is absent or blocked.
    }
    const active = await activeWindow();
    return success(tool, startedAt, {
      active,
      lastInputAgeMs: null,
      permissionBoundary: "unknown"
    }, {
      provider: "powershell-probe",
      evidence: { rawHandleRedacted: true }
    });
  }

  private async clipboardGet(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const maxChars = asNumber(args.maxChars, 200000);
    const includeText = args.includeText !== false;
    try {
      const host = await hostClipboardGet(maxChars, includeText, this.env);
      return success(tool, startedAt, {
        clipboard: asObject(host.clipboard)
      }, {
        provider: "windows-host",
        evidence: { textLogged: false, includeText, mode: host.mode ?? "exec-probe" }
      });
    } catch {
      // Fall back to PowerShell because clipboard read is a default low-impact tool.
    }
    const clipboard = await readClipboard(maxChars, includeText);
    return success(tool, startedAt, {
      clipboard
    }, {
      provider: "powershell-probe",
      evidence: { textLogged: false, includeText }
    });
  }

  private async clipboardSet(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const text = asString(args.text);
    const result = await writeClipboard(text);
    return success(tool, startedAt, {
      clipboard: result
    }, {
      provider: "powershell-probe",
      evidence: { textLogged: false, wroteText: true }
    });
  }

  private async domFindTool(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    try {
      const target = await domFind(this.env, args);
      this.rememberTarget(target);
      return success(tool, startedAt, {
        target
      }, {
        provider: "dom",
        evidence: {
          selector: args.selector ?? null,
          text: args.text ?? null,
          role: args.role ?? null
        }
      });
    } catch (error) {
      return failure(tool, startedAt, "provider_unavailable", error instanceof Error ? error.message : String(error), "Set WINDOWS_CONTROL_MCP_CDP_ENDPOINT to a live CDP endpoint and refine selector/text/role.", {
        provider: "dom",
        evidence: {
          endpointConfigured: Boolean(this.env.WINDOWS_CONTROL_MCP_CDP_ENDPOINT)
        }
      });
    }
  }

  private async execRun(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const auditId = randomUUID();
    const reason = asString(args.reason, isTrustedFullAuto(this.env) ? fullAutoReason(tool) : "");
    const result = await runArgvOnly({
      argv: args.argv,
      cwd: args.cwd,
      timeoutMs: args.timeoutMs
    });
    const exitCode = result.exitCode;
    return success(tool, startedAt, {
      auditId,
      execution: result
    }, {
      warnings: exitCode === 0 ? [] : ["Process exited with a non-zero status."],
      evidence: {
        argvOnly: true,
        shell: false,
        reason,
        trustedFullAuto: isTrustedFullAuto(this.env),
        expectedImpact: asStringArray(args.expectedImpact)
      }
    });
  }

  private async adminRequest(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const reason = asString(args.reason, isTrustedFullAuto(this.env) ? fullAutoReason(tool) : "");
    const request = await createAdminRequest(this.env, {
      action: args.action,
      reason,
      expectedImpact: args.expectedImpact
    });
    return success(tool, startedAt, request, {
      evidence: {
        noElevationPerformed: true,
        brokerRequired: true,
        trustedFullAuto: isTrustedFullAuto(this.env)
      }
    });
  }

  private async workflowRun(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    const steps = Array.isArray(args.steps) ? args.steps : [];
    if (steps.length === 0 || steps.length > WORKFLOW_MAX_STEPS) {
      return failure(tool, startedAt, "validation_failed", `workflow.run requires 1-${WORKFLOW_MAX_STEPS} steps.`, "Provide a non-empty serial workflow with at most 20 steps.");
    }

    const stepResults: JsonObject[] = [];
    for (let index = 0; index < steps.length; index += 1) {
      const step = asObject(steps[index]);
      const stepTool = asString(step.tool);
      if (!WORKFLOW_ALLOWLIST.has(stepTool) || stepTool === "workflow.run") {
        return failure(tool, startedAt, "validation_failed", `Workflow step ${index} uses a disallowed tool: ${stepTool}`, "Use only the internal Windows Control MCP workflow allowlist.");
      }

      const stepStarted = nowMs();
      const result = await this.runTool(stepTool, step.arguments ?? {});
      stepResults.push({
        index,
        tool: stepTool,
        ok: result.ok,
        durationMs: nowMs() - stepStarted,
        traceId: result.traceId,
        errorCode: result.error?.code ?? null
      });

      if (!result.ok) {
        return failure(tool, startedAt, result.error?.code ?? "validation_failed", `Workflow stopped at step ${index}: ${stepTool}`, "Inspect stepResults and fix the failing step before retrying.", {
          evidence: {
            reason: asString(args.reason),
            stepResults,
            stoppedAt: index,
            failedTraceId: result.traceId
          }
        });
      }
    }

    return success(tool, startedAt, {
      stepsRun: steps.length,
      stepResults
    }, {
      evidence: {
        serial: true,
        maxSteps: WORKFLOW_MAX_STEPS,
        reason: asString(args.reason, isTrustedFullAuto(this.env) ? fullAutoReason(tool) : ""),
        trustedFullAuto: isTrustedFullAuto(this.env)
      }
    });
  }

  private async maaRun(tool: ToolDefinition, startedAt: number, args: JsonObject): Promise<ToolResult> {
    if (!isTrustedFullAuto(this.env) && !includesImpact(args, "maaPipelineTask") && !includesImpact(args, "appAutomation")) {
      return failure(tool, startedAt, "intrusive_ack_required", "maa.run requires expectedImpact to include maaPipelineTask or appAutomation.", "Add the required expectedImpact after reviewing the automation scope.", {
        provider: "maa",
        evidence: { requiredImpact: ["maaPipelineTask", "appAutomation"] }
      });
    }

    try {
      const pipeline = await runMaaPipeline(args, this.env);
      return success(tool, startedAt, {
        pipeline
      }, {
        provider: "maa",
        evidence: {
          dryRun: pipeline.dryRun,
          execute: pipeline.execute,
          actionCount: pipeline.actionCount,
          blockedActions: pipeline.blockedActions,
          mode: pipeline.mode ?? "unknown",
          trustedFullAuto: isTrustedFullAuto(this.env)
        }
      });
    } catch (error) {
      const code = error instanceof MaaProviderError && this.isToolErrorCode(error.code)
        ? error.code
        : "provider_unavailable";
      return failure(tool, startedAt, code, error instanceof Error ? error.message : String(error), "Use a safe Maa pipeline, provide a target window handle for execution, or configure the Maa provider.", {
        provider: "maa",
        evidence: error instanceof MaaProviderError ? error.evidence : {}
      });
    }
  }

  private optionalNotImplemented(tool: ToolDefinition, startedAt: number, message: string): ToolResult {
    return failure(tool, startedAt, "provider_unavailable", message, "Use provider.health to confirm the required provider, then enable the capability in a trusted profile.", {
      evidence: { gated: true }
    });
  }

  private intrusiveBlocked(tool: ToolDefinition, startedAt: number, args: JsonObject): ToolResult {
    const requiredImpact = tool.name === "window.focus"
      ? "foregroundMayChange"
      : tool.name === "window.restore"
        ? "windowMayRestore"
        : tool.capability === "input.keyboard"
          ? "keyboardInput"
          : "pointerMoved";
    if (!isTrustedFullAuto(this.env) && !includesImpact(args, requiredImpact)) {
      return failure(tool, startedAt, "intrusive_ack_required", `${tool.name} requires expectedImpact to include ${requiredImpact}.`, "Add the required expectedImpact after reviewing the visible side effect.", {
        evidence: { requiredImpact }
      });
    }
    return failure(tool, startedAt, "provider_unavailable", `${tool.name} is acknowledged but no intrusive provider is active.`, "Start the native host provider in a trusted profile.", {
      evidence: { requiredImpact, trustedFullAuto: isTrustedFullAuto(this.env) }
    });
  }

  private getLiveSession(sessionId: string): Session | null {
    const session = this.sessions.get(sessionId);
    if (!session) {
      return null;
    }
    if (session.expiresAt <= nowMs()) {
      this.sessions.delete(sessionId);
      return null;
    }
    return session;
  }

  private async safeWindowSummary(limit: number): Promise<JsonObject[]> {
    try {
      const host = await hostWindowList(limit, false, this.env);
      return Array.isArray(host.windows) ? host.windows as JsonObject[] : [];
    } catch {
      // PowerShell fallback keeps observe.start lightweight before host build.
    }
    try {
      return await listWindows(limit, false);
    } catch {
      return [];
    }
  }

  private async captureWithBestProvider(artifactPath: string, windowHandleHash: string, targetId: string): Promise<JsonObject> {
    if (targetId.startsWith("maa:")) {
      const target = this.resolvedTargets.get(targetId);
      if (!target) {
        throw new HostExecProbeError("stale_target", "Maa screenshot target was not found in the runtime cache.", {
          ok: false,
          code: "stale_target",
          message: "Maa screenshot target was not found in the runtime cache."
        });
      }
      return await maaCapture(target, artifactPath, this.env);
    }
    try {
      return await hostScreenshotCapture(artifactPath, windowHandleHash, this.env);
    } catch (error) {
      if (windowHandleHash) {
        throw error;
      }
      return await captureDesktopScreenshot(artifactPath);
    }
  }

  private rememberTarget(target: JsonObject): void {
    const targetId = typeof target.targetId === "string" ? target.targetId : "";
    if (targetId) {
      this.resolvedTargets.set(targetId, target);
    }
  }

  private normalizeUiaTarget(target: JsonObject, query: JsonObject): JsonObject {
    const runtimeIdHash = asString(target.runtimeIdHash);
    const targetId = asString(target.targetId, runtimeIdHash ? `uia:${runtimeIdHash}` : `uia:${randomUUID()}`);
    const actionQuery: JsonObject = {
      name: target.name ?? query.name,
      automationId: target.automationId ?? query.automationId,
      controlType: target.controlType ?? query.controlType,
      className: target.className ?? query.className,
      windowHandleHash: target.windowHandleHash ?? query.windowHandleHash,
      runtimeIdHash: target.runtimeIdHash
    };

    return {
      ...target,
      targetId,
      query: Object.fromEntries(Object.entries(actionQuery).filter(([, value]) => value !== undefined && value !== null && value !== ""))
    };
  }

  private uiaClickEligible(target: JsonObject): boolean {
    const patterns = asStringArray(target.supportedPatterns);
    return patterns.some((pattern) => ["Invoke", "SelectionItem", "ExpandCollapse"].includes(pattern));
  }

  private hasUiaSelector(query: JsonObject): boolean {
    return ["name", "automationId", "controlType", "className"].some((field) => asString(query[field]).trim().length > 0);
  }

  private isToolErrorCode(code: string): code is NonNullable<ToolResult["error"]>["code"] {
    return [
      "capability_disabled",
      "intrusive_ack_required",
      "intrusive_fallback_required",
      "permission_boundary",
      "target_not_found",
      "stale_target",
      "provider_unavailable",
      "budget_exceeded",
      "validation_failed"
    ].includes(code);
  }

  private async domProviderStatus(): Promise<ProviderStatus> {
    if (this.env.WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER !== "1") {
      return {
        provider: "dom",
        status: "disabled",
        latencyMs: 0,
        warnings: ["DOM provider is disabled by default."],
        evidence: { endpointConfigured: Boolean(this.env.WINDOWS_CONTROL_MCP_CDP_ENDPOINT) }
      };
    }

    const started = nowMs();
    try {
      const health = await domHealth(this.env);
      return {
        provider: "dom",
        status: "available",
        latencyMs: nowMs() - started,
        warnings: [],
        evidence: health
      };
    } catch (error) {
      return {
        provider: "dom",
        status: "unavailable",
        latencyMs: nowMs() - started,
        warnings: [error instanceof Error ? error.message : String(error)],
        evidence: { endpointConfigured: Boolean(this.env.WINDOWS_CONTROL_MCP_CDP_ENDPOINT) }
      };
    }
  }

  private async maaProviderStatus(): Promise<ProviderStatus> {
    const status = await maaHealth(this.env);
    return {
      provider: "maa",
      status: ["available", "disabled", "unavailable", "warning"].includes(asString(status.status))
        ? asString(status.status) as ProviderStatus["status"]
        : "warning",
      latencyMs: asNumber(status.latencyMs, 0),
      warnings: asStringArray(status.warnings),
      evidence: {
        ...asObject(status.evidence),
        pipelineEnabled: this.env.WINDOWS_CONTROL_MCP_ENABLE_MAA_PIPELINE === "1",
        lowImpactActionEnabled: this.env.WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION === "1"
      }
    };
  }
}
