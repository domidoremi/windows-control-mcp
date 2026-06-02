import { randomUUID } from "node:crypto";
import { writeFile } from "node:fs/promises";

import type { JsonObject, RuntimeEnv } from "./types.js";

type CdpPage = {
  id?: string;
  type?: string;
  title?: string;
  url?: string;
  webSocketDebuggerUrl?: string;
};

type CdpResponse = {
  id?: number;
  result?: JsonObject;
  error?: JsonObject;
};

type DomProviderErrorCode =
  | "provider_unavailable"
  | "target_not_found"
  | "stale_target"
  | "validation_failed"
  | "intrusive_fallback_required";

type PageConstraints = {
  pageId?: string;
  pageUrl?: string;
  pageTitle?: string;
};

export class DomProviderError extends Error {
  readonly code: DomProviderErrorCode;
  readonly evidence: JsonObject;

  constructor(code: DomProviderErrorCode, message: string, evidence: JsonObject = {}) {
    super(message);
    this.name = "DomProviderError";
    this.code = code;
    this.evidence = evidence;
  }
}

function endpoint(env: RuntimeEnv): string {
  return (env.WINDOWS_CONTROL_MCP_CDP_ENDPOINT ?? "").replace(/\/+$/, "");
}

function assertConfigured(env: RuntimeEnv): string {
  const value = endpoint(env);
  if (!value) {
    throw new DomProviderError("provider_unavailable", "WINDOWS_CONTROL_MCP_CDP_ENDPOINT is not configured.");
  }
  return value;
}

async function fetchJson<T>(url: string, timeoutMs = 2000): Promise<T> {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const response = await fetch(url, { signal: controller.signal });
    if (!response.ok) {
      throw new Error(`CDP endpoint returned HTTP ${response.status} for ${url}`);
    }
    return await response.json() as T;
  } finally {
    clearTimeout(timer);
  }
}

async function listPages(env: RuntimeEnv): Promise<CdpPage[]> {
  const base = assertConfigured(env);
  try {
    return await fetchJson<CdpPage[]>(`${base}/json/list`);
  } catch (error) {
    if (error instanceof DomProviderError) {
      throw error;
    }
    throw new DomProviderError(
      "provider_unavailable",
      error instanceof Error ? error.message : "CDP page list is unavailable.",
      { endpoint: base }
    );
  }
}

async function cdpCall(wsUrl: string, method: string, params: JsonObject, timeoutMs = 3000): Promise<CdpResponse> {
  try {
    return await new Promise((resolve, reject) => {
      const ws = new WebSocket(wsUrl);
      const id = 1;
      const timer = setTimeout(() => {
        ws.close();
        reject(new Error(`CDP ${method} timed out after ${timeoutMs}ms`));
      }, timeoutMs);

      ws.addEventListener("open", () => {
        ws.send(JSON.stringify({ id, method, params }));
      });
      ws.addEventListener("message", (event) => {
        const payload = JSON.parse(String(event.data)) as CdpResponse;
        if (payload.id !== id) {
          return;
        }
        clearTimeout(timer);
        ws.close();
        if (payload.error) {
          reject(new Error(String(payload.error.message ?? `CDP ${method} failed`)));
          return;
        }
        resolve(payload);
      });
      ws.addEventListener("error", () => {
        clearTimeout(timer);
        reject(new Error(`CDP websocket error for ${wsUrl}`));
      });
    });
  } catch (error) {
    throw new DomProviderError(
      "provider_unavailable",
      error instanceof Error ? error.message : `CDP ${method} failed.`,
      { method }
    );
  }
}

function domFindExpression(query: JsonObject): string {
  const selector = typeof query.selector === "string" ? query.selector : "";
  const text = typeof query.text === "string" ? query.text : "";
  const role = typeof query.role === "string" ? query.role : "";
  return `(() => {
    const selector = ${JSON.stringify(selector)};
    const text = ${JSON.stringify(text)};
    const role = ${JSON.stringify(role)};
    const all = selector ? Array.from(document.querySelectorAll(selector)) : Array.from(document.querySelectorAll("*"));
    const match = all.find((node) => {
      const byText = !text || (node.textContent || "").includes(text);
      const byRole = !role || node.getAttribute("role") === role || node.getAttribute("aria-role") === role;
      return byText && byRole;
    });
    if (!match) return { found: false };
    const rect = match.getBoundingClientRect();
    return {
      found: true,
      tagName: match.tagName,
      id: match.id || null,
      role: match.getAttribute("role") || null,
      name: match.getAttribute("aria-label") || (match.textContent || "").trim().slice(0, 200),
      bounds: { left: rect.left, top: rect.top, width: rect.width, height: rect.height },
      href: match.href || null
    };
  })()`;
}

export async function domHealth(env: RuntimeEnv): Promise<JsonObject> {
  const base = assertConfigured(env);
  const version = await fetchJson<JsonObject>(`${base}/json/version`);
  const pages = await listPages(env);
  return {
    endpoint: base,
    browser: version.Browser ?? version.browser ?? "unknown",
    protocolVersion: version["Protocol-Version"] ?? version.protocolVersion ?? "unknown",
    pageCount: pages.length,
    pages: pages.map((page) => ({
      id: page.id ?? null,
      type: page.type ?? null,
      title: page.title ?? null,
      url: page.url ?? null
    }))
  };
}

function asNonEmptyString(value: unknown): string | undefined {
  return typeof value === "string" && value.trim().length > 0 ? value.trim() : undefined;
}

function pageConstraintsFromQuery(query: JsonObject): PageConstraints {
  return {
    pageId: asNonEmptyString(query.pageId),
    pageUrl: asNonEmptyString(query.pageUrl) ?? asNonEmptyString(query.url),
    pageTitle: asNonEmptyString(query.pageTitle) ?? asNonEmptyString(query.title)
  };
}

function pageConstraintsFromTarget(target: JsonObject): PageConstraints {
  const pageInfo = target.page && typeof target.page === "object" ? target.page as JsonObject : {};
  const pageId = asNonEmptyString(pageInfo.id);
  if (pageId) {
    return { pageId };
  }
  return {
    pageUrl: asNonEmptyString(pageInfo.url),
    pageTitle: asNonEmptyString(pageInfo.title)
  };
}

function pagePreview(page: CdpPage): JsonObject {
  return {
    id: page.id ?? null,
    type: page.type ?? null,
    title: page.title ?? null,
    url: page.url ?? null
  };
}

function hasPageConstraints(constraints: PageConstraints): boolean {
  return Boolean(constraints.pageId || constraints.pageUrl || constraints.pageTitle);
}

function pageSatisfiesConstraints(page: CdpPage, constraints: PageConstraints): boolean {
  if (constraints.pageId && page.id !== constraints.pageId) {
    return false;
  }
  if (constraints.pageUrl) {
    const url = page.url ?? "";
    if (url !== constraints.pageUrl && !url.includes(constraints.pageUrl)) {
      return false;
    }
  }
  if (constraints.pageTitle) {
    const title = page.title ?? "";
    if (title !== constraints.pageTitle && !title.includes(constraints.pageTitle)) {
      return false;
    }
  }
  return true;
}

function selectablePages(pages: CdpPage[]): CdpPage[] {
  const withWebsocket = pages.filter((page) => page.webSocketDebuggerUrl);
  const browserPages = withWebsocket.filter((page) => page.type === "page");
  return browserPages.length > 0 ? browserPages : withWebsocket;
}

function selectPage(pages: CdpPage[], constraints: PageConstraints, source: "query" | "target"): CdpPage {
  const candidates = selectablePages(pages);
  if (candidates.length === 0) {
    throw new DomProviderError("provider_unavailable", "No CDP page websocket is available.", {
      pageCount: pages.length
    });
  }

  const constrained = hasPageConstraints(constraints);
  const matches = constrained
    ? candidates.filter((page) => pageSatisfiesConstraints(page, constraints))
    : candidates;

  if (matches.length === 1) {
    return matches[0];
  }

  const evidence = {
    source,
    pageCount: candidates.length,
    pageMatches: matches.length,
    requestedPageId: constraints.pageId ?? null,
    requestedPageUrl: constraints.pageUrl ?? null,
    requestedPageTitle: constraints.pageTitle ?? null,
    pages: candidates.slice(0, 8).map(pagePreview)
  };

  if (matches.length === 0) {
    throw new DomProviderError(
      source === "target" && constraints.pageId ? "stale_target" : "target_not_found",
      source === "target"
        ? "DOM target page is no longer available."
        : "DOM page constraints did not match a current CDP page.",
      evidence
    );
  }

  throw new DomProviderError(
    "validation_failed",
    "DOM page selection is ambiguous; provide pageId, pageUrl, or pageTitle.",
    evidence
  );
}

async function pageForTarget(env: RuntimeEnv, target: JsonObject): Promise<CdpPage> {
  const pages = await listPages(env);
  const constraints = pageConstraintsFromTarget(target);
  const page = selectPage(pages, constraints, "target");
  if (!page?.webSocketDebuggerUrl) {
    throw new DomProviderError("provider_unavailable", "No CDP page websocket is available.");
  }
  return page;
}

function domTargetLookupExpression(target: JsonObject): string {
  const id = typeof target.id === "string" ? target.id : "";
  const role = typeof target.role === "string" ? target.role : "";
  const name = typeof target.name === "string" ? target.name : "";
  const tagName = typeof target.tagName === "string" ? target.tagName : "";
  return `(() => {
    const id = ${JSON.stringify(id)};
    const role = ${JSON.stringify(role)};
    const name = ${JSON.stringify(name)};
    const tagName = ${JSON.stringify(tagName)};
    if (id) {
      const byId = document.getElementById(id);
      if (byId) return byId;
    }
    const all = Array.from(document.querySelectorAll("*"));
    return all.find((node) => {
      const byRole = !role || node.getAttribute("role") === role || node.getAttribute("aria-role") === role;
      const byName = !name || (node.getAttribute("aria-label") || node.textContent || "").includes(name);
      const byTag = !tagName || node.tagName === tagName;
      return byRole && byName && byTag;
    }) || null;
  })()`;
}

export async function domFind(env: RuntimeEnv, query: JsonObject): Promise<JsonObject> {
  const pages = await listPages(env);
  const page = selectPage(pages, pageConstraintsFromQuery(query), "query");
  if (!page?.webSocketDebuggerUrl) {
    throw new DomProviderError("provider_unavailable", "No CDP page websocket is available.");
  }

  const response = await cdpCall(page.webSocketDebuggerUrl, "Runtime.evaluate", {
    expression: domFindExpression(query),
    returnByValue: true,
    awaitPromise: false
  });
  const result = response.result?.result as JsonObject | undefined;
  const value = result?.value as JsonObject | undefined;
  if (!value?.found) {
    throw new DomProviderError("target_not_found", "DOM target was not found.", {
      page: pagePreview(page)
    });
  }

  return {
    targetId: `dom:${page.id ?? "page"}:${randomUUID()}`,
    route: "dom",
    page: {
      id: page.id ?? null,
      title: page.title ?? null,
      url: page.url ?? null
    },
    ...value
  };
}

export async function domClick(env: RuntimeEnv, target: JsonObject): Promise<JsonObject> {
  const page = await pageForTarget(env, target);
  const response = await cdpCall(page.webSocketDebuggerUrl!, "Runtime.evaluate", {
    expression: `(() => {
      const node = ${domTargetLookupExpression(target)};
      if (!node) return { ok: false, reason: "target_not_found" };
      node.click();
      const rect = node.getBoundingClientRect();
      return {
        ok: true,
        action: "click",
        bounds: { left: rect.left, top: rect.top, width: rect.width, height: rect.height }
      };
    })()`,
    returnByValue: true,
    awaitPromise: false
  });
  const value = (response.result?.result as JsonObject | undefined)?.value as JsonObject | undefined;
  if (!value?.ok) {
    throw new Error(String(value?.reason ?? "DOM click failed."));
  }
  return {
    ...value,
    page: target.page ?? null
  };
}

export async function domScroll(env: RuntimeEnv, target: JsonObject, direction: string, amount: number): Promise<JsonObject> {
  const page = await pageForTarget(env, target);
  const delta = Math.max(1, Math.min(amount, 20)) * 120;
  const dx = direction === "left" ? -delta : direction === "right" ? delta : 0;
  const dy = direction === "up" ? -delta : direction === "down" ? delta : 0;
  const response = await cdpCall(page.webSocketDebuggerUrl!, "Runtime.evaluate", {
    expression: `(() => {
      const node = ${domTargetLookupExpression(target)};
      if (!node) return { ok: false, reason: "target_not_found" };
      node.scrollBy ? node.scrollBy(${dx}, ${dy}) : window.scrollBy(${dx}, ${dy});
      const rect = node.getBoundingClientRect();
      return {
        ok: true,
        action: "scroll",
        direction: ${JSON.stringify(direction)},
        amount: ${amount},
        bounds: { left: rect.left, top: rect.top, width: rect.width, height: rect.height }
      };
    })()`,
    returnByValue: true,
    awaitPromise: false
  });
  const value = (response.result?.result as JsonObject | undefined)?.value as JsonObject | undefined;
  if (!value?.ok) {
    throw new Error(String(value?.reason ?? "DOM scroll failed."));
  }
  return {
    ...value,
    page: target.page ?? null
  };
}

export async function domSetValue(env: RuntimeEnv, target: JsonObject, value: string): Promise<JsonObject> {
  const page = await pageForTarget(env, target);
  const response = await cdpCall(page.webSocketDebuggerUrl!, "Runtime.evaluate", {
    expression: `(() => {
      const node = ${domTargetLookupExpression(target)};
      const value = ${JSON.stringify(value)};
      if (!node) return { ok: false, reason: "target_not_found" };
      if ("value" in node) {
        node.value = value;
      } else if (node.isContentEditable) {
        node.textContent = value;
      } else {
        return { ok: false, reason: "intrusive_fallback_required" };
      }
      node.dispatchEvent(new Event("input", { bubbles: true }));
      node.dispatchEvent(new Event("change", { bubbles: true }));
      const rect = node.getBoundingClientRect();
      return {
        ok: true,
        action: "setValue",
        valueLength: value.length,
        bounds: { left: rect.left, top: rect.top, width: rect.width, height: rect.height }
      };
    })()`,
    returnByValue: true,
    awaitPromise: false
  });
  const result = response.result?.result as JsonObject | undefined;
  const action = result?.value as JsonObject | undefined;
  if (!action?.ok) {
    const reason = String(action?.reason ?? "DOM setValue failed.");
    if (reason === "target_not_found") {
      throw new DomProviderError("stale_target", "DOM setValue target was not found on the current page.");
    }
    if (reason === "intrusive_fallback_required") {
      throw new DomProviderError("intrusive_fallback_required", "DOM node does not expose a low-impact value route.");
    }
    throw new DomProviderError("provider_unavailable", reason);
  }
  return {
    ...action,
    page: target.page ?? null
  };
}

export async function domSelect(env: RuntimeEnv, target: JsonObject, value: string): Promise<JsonObject> {
  const page = await pageForTarget(env, target);
  const response = await cdpCall(page.webSocketDebuggerUrl!, "Runtime.evaluate", {
    expression: `(() => {
      const node = ${domTargetLookupExpression(target)};
      const value = ${JSON.stringify(value)};
      if (!node) return { ok: false, reason: "target_not_found" };
      if (!(node instanceof HTMLSelectElement)) {
        return { ok: false, reason: "intrusive_fallback_required" };
      }
      const options = Array.from(node.options);
      const option = options.find((item) => item.value === value || item.label === value || item.text === value);
      if (!option) {
        return { ok: false, reason: "target_not_found" };
      }
      node.value = option.value;
      option.selected = true;
      node.dispatchEvent(new Event("input", { bubbles: true }));
      node.dispatchEvent(new Event("change", { bubbles: true }));
      const rect = node.getBoundingClientRect();
      return {
        ok: true,
        action: "select",
        selectedIndex: node.selectedIndex,
        optionCount: options.length,
        valueLength: value.length,
        bounds: { left: rect.left, top: rect.top, width: rect.width, height: rect.height }
      };
    })()`,
    returnByValue: true,
    awaitPromise: false
  });
  const result = response.result?.result as JsonObject | undefined;
  const action = result?.value as JsonObject | undefined;
  if (!action?.ok) {
    const reason = String(action?.reason ?? "DOM select failed.");
    if (reason === "target_not_found") {
      throw new DomProviderError("target_not_found", "DOM select target or option was not found.");
    }
    if (reason === "intrusive_fallback_required") {
      throw new DomProviderError("intrusive_fallback_required", "DOM node does not expose a low-impact select route.");
    }
    throw new DomProviderError("provider_unavailable", reason);
  }
  return {
    ...action,
    page: target.page ?? null
  };
}

export async function domCapture(env: RuntimeEnv, target: JsonObject, outputPath: string): Promise<JsonObject> {
  const page = await pageForTarget(env, target);
  const response = await cdpCall(page.webSocketDebuggerUrl!, "Page.captureScreenshot", {
    format: "png",
    fromSurface: true
  }, 10_000);
  const data = typeof response.result?.data === "string" ? response.result.data : "";
  if (!data) {
    throw new Error("CDP screenshot response did not include image data.");
  }
  const image = Buffer.from(data, "base64");
  await writeFile(outputPath, image);
  return {
    ok: true,
    provider: "dom",
    mode: "cdp",
    path: outputPath,
    bytes: image.length,
    width: null,
    height: null,
    left: null,
    top: null,
    captureMethod: "cdp-page-capture",
    captureReliable: true,
    fallbackRequired: false,
    windowState: "content-captured",
    targetId: target.targetId ?? null,
    page: target.page ?? page
  };
}
