import { randomUUID } from "node:crypto";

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

function endpoint(env: RuntimeEnv): string {
  return (env.WINDOWS_CONTROL_MCP_CDP_ENDPOINT ?? "").replace(/\/+$/, "");
}

function assertConfigured(env: RuntimeEnv): string {
  const value = endpoint(env);
  if (!value) {
    throw new Error("WINDOWS_CONTROL_MCP_CDP_ENDPOINT is not configured.");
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
  return await fetchJson<CdpPage[]>(`${base}/json/list`);
}

async function cdpCall(wsUrl: string, method: string, params: JsonObject, timeoutMs = 3000): Promise<CdpResponse> {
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

function pageMatches(page: CdpPage, pageId: string | undefined): boolean {
  return !pageId || page.id === pageId;
}

async function pageForTarget(env: RuntimeEnv, target: JsonObject): Promise<CdpPage> {
  const pages = await listPages(env);
  const pageInfo = target.page && typeof target.page === "object" ? target.page as JsonObject : {};
  const pageId = typeof pageInfo.id === "string" ? pageInfo.id : undefined;
  const page = pages.find((item) => pageMatches(item, pageId) && item.webSocketDebuggerUrl)
    ?? pages.find((item) => item.webSocketDebuggerUrl);
  if (!page?.webSocketDebuggerUrl) {
    throw new Error("No CDP page websocket is available.");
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
  const page = pages.find((item) => item.type === "page" && item.webSocketDebuggerUrl) ?? pages.find((item) => item.webSocketDebuggerUrl);
  if (!page?.webSocketDebuggerUrl) {
    throw new Error("No CDP page websocket is available.");
  }

  const response = await cdpCall(page.webSocketDebuggerUrl, "Runtime.evaluate", {
    expression: domFindExpression(query),
    returnByValue: true,
    awaitPromise: false
  });
  const result = response.result?.result as JsonObject | undefined;
  const value = result?.value as JsonObject | undefined;
  if (!value?.found) {
    throw new Error("DOM target was not found.");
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
