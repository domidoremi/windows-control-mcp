import { existsSync, readFileSync } from "node:fs";
import { isAbsolute, join, resolve } from "node:path";

const defaultRoot = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const argv = process.argv.slice(2);
const root = resolveInputPath(readOption("--root") ?? defaultRoot);
const issues = [];

const requiredMarkers = [
  {
    id: "stdio-client-transport",
    text: "StdioClientTransport",
    requirement: "smoke must exercise the built MCP stdio server through the local stdio client"
  },
  {
    id: "default-stdio-smoke",
    text: "async function mcpStdioSmoke()",
    requirement: "smoke must keep a default-profile stdio client flow"
  },
  {
    id: "full-auto-stdio-smoke",
    text: "async function mcpStdioFullAutoSmoke()",
    requirement: "smoke must keep a dev/full-auto stdio client flow"
  },
  {
    id: "agent-decision-stdio-smoke",
    text: "async function mcpAgentDecisionSmoke()",
    requirement: "smoke must keep a real stdio agent decision flow"
  },
  {
    id: "agent-decision-recovery-log",
    text: "mcp-agent-decision-smoke-ok",
    requirement: "agent decision smoke must report a distinct success marker"
  },
  {
    id: "agent-decision-plan-retry",
    text: "idempotencyKey: \"agent-decision-preview\"",
    requirement: "agent decision smoke must retry a dry-run plan with expectedPlanId and idempotencyKey"
  },
  {
    id: "tools-list-schema",
    text: "assertToolResultOutputSchema",
    requirement: "tools/list smoke must validate stable ToolResult output schemas"
  },
  {
    id: "tools-list-metadata",
    text: "windows-control-mcp/capability",
    requirement: "tools/list smoke must validate windows-control-mcp metadata"
  },
  {
    id: "tools-list-annotations",
    text: "readOnlyHint",
    requirement: "tools/list smoke must validate MCP annotations"
  },
  {
    id: "structured-content-parity",
    text: "structuredContent",
    requirement: "tools/call smoke must validate text and structuredContent parity"
  },
  {
    id: "unknown-tool-validation",
    text: "missing.tool",
    requirement: "tools/call smoke must validate unknown tool failures"
  },
  {
    id: "argument-validation",
    text: "validationReason",
    requirement: "tools/call smoke must validate published input schema failures"
  },
  {
    id: "hidden-tool-gating",
    text: "capability_disabled",
    requirement: "smoke must validate hidden tool gating in the default profile"
  },
  {
    id: "full-auto-exec",
    text: "mcp-full-auto",
    requirement: "smoke must validate dev/full-auto exec visibility and execution"
  },
  {
    id: "agent-lifecycle",
    text: "agentLifecycleSmoke",
    requirement: "smoke must keep agent lifecycle coverage"
  }
];

const requiredCatalogTestMarkers = [
  {
    id: "adapter-internal-error",
    text: "TestHealthDebugResultIncludesOutputBudget",
    requirement: "MCP adapter unit coverage must validate structured internal_error failures"
  },
  {
    id: "adapter-onerror-reporting",
    text: "TestDefaultToolListMatchesContract",
    requirement: "MCP adapter unit coverage must validate server.onerror reporting for uncaught runtime failures"
  },
  {
    id: "unknown-tool-next-action",
    text: "Use capabilities.list or tools/list",
    requirement: "MCP adapter unit coverage must validate unknown-tool nextAction guidance"
  },
  {
    id: "schema-validation-evidence",
    text: "recommended evidence =",
    requirement: "MCP adapter unit coverage must validate input schema failure evidence"
  }
];

function readOption(name) {
  const index = argv.indexOf(name);
  if (index !== -1) {
    return argv[index + 1] ?? null;
  }
  const prefix = `${name}=`;
  const inline = argv.find((item) => item.startsWith(prefix));
  return inline ? inline.slice(prefix.length) : null;
}

function resolveInputPath(path) {
  return isAbsolute(path) ? path : join(defaultRoot, path);
}

function addIssue(code, message, details = {}) {
  issues.push({ code, message, ...details });
}

const smokePath = join(root, "scripts", "smoke.mjs");
const catalogTestPath = join(root, "native", "go", "internal", "core", "runtime_test.go");
const text = existsSync(smokePath) ? readFileSync(smokePath, "utf8").replace(/^\uFEFF/, "") : null;
const catalogTestText = existsSync(catalogTestPath) ? readFileSync(catalogTestPath, "utf8").replace(/^\uFEFF/, "") : null;

if (text === null) {
  addIssue("smoke_script_missing", "Core smoke script is missing.", { path: smokePath });
} else {
  for (const marker of requiredMarkers) {
    if (!text.includes(marker.text)) {
      addIssue("smoke_contract_marker_missing", "Core smoke script is missing required MCP delivery coverage.", {
        marker: marker.id,
        requirement: marker.requirement
      });
    }
  }
}

if (catalogTestText === null) {
  addIssue("mcp_catalog_test_missing", "MCP catalog test file is missing.", { path: catalogTestPath });
} else {
  for (const marker of requiredCatalogTestMarkers) {
    if (!catalogTestText.includes(marker.text)) {
      addIssue("mcp_catalog_test_marker_missing", "MCP catalog tests are missing required adapter failure coverage.", {
        marker: marker.id,
        requirement: marker.requirement
      });
    }
  }
}

const result = {
  ok: issues.length === 0,
  projectRoot: root,
  smokePath,
  catalogTestPath,
  requiredMarkerCount: requiredMarkers.length,
  requiredMarkers: requiredMarkers.map((marker) => ({
    id: marker.id,
    requirement: marker.requirement,
    present: text === null ? false : text.includes(marker.text)
  })),
  requiredCatalogTestMarkerCount: requiredCatalogTestMarkers.length,
  requiredCatalogTestMarkers: requiredCatalogTestMarkers.map((marker) => ({
    id: marker.id,
    requirement: marker.requirement,
    present: catalogTestText === null ? false : catalogTestText.includes(marker.text)
  })),
  issueCount: issues.length,
  issues
};

console.log(JSON.stringify(result));

if (!result.ok) {
  process.exit(1);
}
