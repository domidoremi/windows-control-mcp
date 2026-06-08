import { existsSync, readFileSync } from "node:fs";
import { isAbsolute, join, resolve } from "node:path";

const defaultRoot = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const argv = process.argv.slice(2);
const root = resolveInputPath(readOption("--root") ?? defaultRoot);
const issues = [];

const fileContracts = [
  {
    path: "packages/core/src/tool-catalog.ts",
    markers: [
      {
        id: "default-health-entry",
        text: "\"health\"",
        requirement: "agent discovery must expose a cheap health entrypoint by default"
      },
      {
        id: "default-capabilities-entry",
        text: "\"capabilities.list\"",
        requirement: "agent discovery must expose capabilities.list by default"
      },
      {
        id: "default-provider-health-entry",
        text: "\"provider.health\"",
        requirement: "agent diagnostics must expose provider.health by default"
      },
      {
        id: "response-control-evidence-level",
        text: "const evidenceLevelSchema",
        requirement: "agent calls must expose summary/standard/debug response detail control"
      },
      {
        id: "response-control-output-budget",
        text: "const maxOutputTokensSchema",
        requirement: "agent calls must expose output budget hints"
      },
      {
        id: "automation-plan-gate",
        text: "expectedPlanId: { type: \"string\" }",
        requirement: "agent action flows must retain dry-run plan confirmation"
      },
      {
        id: "automation-replay-key",
        text: "idempotencyKey: { type: \"string\" }",
        requirement: "agent action flows must retain idempotency replay support"
      },
      {
        id: "dangerous-exec-hidden",
        text: "\"exec.run\"",
        requirement: "dangerous execution tools must stay hidden until explicitly enabled"
      },
      {
        id: "workflow-hidden",
        text: "\"workflow.run\"",
        requirement: "multi-step workflow execution must stay hidden until explicitly enabled"
      }
    ]
  },
  {
    path: "packages/core/src/runtime.ts",
    markers: [
      {
        id: "agent-no-autostart",
        text: "agentAutoStart: false",
        requirement: "MCP adapter must not silently start the local HTTP agent"
      },
      {
        id: "capabilities-policy-manifest",
        text: "policyManifest: buildPolicyManifest",
        requirement: "capabilities.list must expose policy and gate state for agents"
      },
      {
        id: "unknown-tool-discovery-hint",
        text: "Use capabilities.list or tools/list to inspect supported tools.",
        requirement: "unknown tools must route agents back to discovery"
      },
      {
        id: "provider-diagnostic-hint",
        text: "Check provider.health for diagnostics.",
        requirement: "provider failures must route agents toward provider diagnostics"
      },
      {
        id: "recovery-summary-next-evidence",
        text: "nextEvidenceLevel",
        requirement: "recoverable failures must expose the next evidence level when useful"
      },
      {
        id: "recovery-summary-next-input",
        text: "nextInputPath",
        requirement: "recoverable failures must expose the next input path when repairable"
      }
    ]
  },
  {
    path: "packages/core/src/result.ts",
    markers: [
      {
        id: "summary-recovery-object",
        text: "summary.recoverySummary",
        requirement: "summary evidence must preserve compact recovery summaries for agents"
      },
      {
        id: "summary-next-tool",
        text: "\"nextTool\"",
        requirement: "summary evidence must retain nextTool when recovery can name a tool"
      },
      {
        id: "summary-next-evidence-level",
        text: "\"nextEvidenceLevel\"",
        requirement: "summary evidence must retain nextEvidenceLevel when recovery needs more detail"
      },
      {
        id: "summary-next-input-path",
        text: "\"nextInputPath\"",
        requirement: "summary evidence must retain nextInputPath for repairable inputs"
      }
    ]
  },
  {
    path: "packages/mcp/src/server.ts",
    markers: [
      {
        id: "mcp-structured-content",
        text: "structuredContent",
        requirement: "MCP calls must return structuredContent for agent parsing"
      },
      {
        id: "mcp-output-budget-schema",
        text: "outputBudget",
        requirement: "MCP output schema must publish output budget evidence"
      },
      {
        id: "mcp-evidence-normalization",
        text: "normalizeEvidenceLevel",
        requirement: "MCP adapter must normalize evidenceLevel for every call"
      },
      {
        id: "mcp-token-budget-argument",
        text: "maxOutputTokens",
        requirement: "MCP adapter must read maxOutputTokens from tool arguments"
      },
      {
        id: "mcp-risk-annotations",
        text: "annotations",
        requirement: "MCP tools/list must publish risk annotations for agent tool selection"
      }
    ]
  },
  {
    path: "packages/mcp/test/catalog.test.ts",
    markers: [
      {
        id: "unit-summary-default",
        text: "mcp summary evidence level omits bulky data while debug preserves it",
        requirement: "unit coverage must prove summary defaults do not flood agent context"
      },
      {
        id: "unit-max-output-tokens",
        text: "mcp server applies maxOutputTokens from tool arguments",
        requirement: "unit coverage must prove output budget arguments reach the adapter"
      },
      {
        id: "unit-risk-annotations",
        text: "mcp server annotations reflect tool risk for visible profile tools",
        requirement: "unit coverage must prove risk annotations match catalog risk"
      },
      {
        id: "unit-provider-diagnostic-recovery",
        text: "mcp summary evidence level exposes scalar provider diagnostic input hints",
        requirement: "unit coverage must prove provider recovery hints stay compact"
      },
      {
        id: "unit-workflow-plan-gate",
        text: "mcp summary evidence level keeps workflow plan gate compact",
        requirement: "unit coverage must prove workflow plan gates stay agent-readable"
      },
      {
        id: "unit-workflow-replay",
        text: "mcp summary evidence level keeps workflow replay compact",
        requirement: "unit coverage must prove workflow replay stays agent-readable"
      }
    ]
  },
  {
    path: "scripts/smoke.mjs",
    markers: [
      {
        id: "smoke-stdio-agent-client",
        text: "StdioClientTransport",
        requirement: "smoke must exercise the built MCP server through a real stdio client"
      },
      {
        id: "smoke-agent-decision-flow",
        text: "async function mcpAgentDecisionSmoke()",
        requirement: "smoke must validate a real agent-style discovery, recovery, diagnostic, and plan-retry flow"
      },
      {
        id: "smoke-agent-decision-log",
        text: "mcp-agent-decision-smoke-ok",
        requirement: "smoke must emit a distinct agent decision success marker"
      },
      {
        id: "smoke-output-budget",
        text: "outputBudget",
        requirement: "smoke must validate output budget schema and results"
      },
      {
        id: "smoke-response-control-args",
        text: "maxOutputTokens",
        requirement: "smoke must validate agent response-control arguments"
      },
      {
        id: "smoke-no-agent-autostart",
        text: "agentAutoStart",
        requirement: "smoke must validate that MCP calls do not auto-start the agent"
      },
      {
        id: "smoke-plan-first-action",
        text: "dryRun: true",
        requirement: "smoke must validate plan-first action flow"
      },
      {
        id: "smoke-plan-retry-idempotency",
        text: "idempotencyKey: \"agent-decision-preview\"",
        requirement: "smoke must validate a plan retry carrying expectedPlanId and idempotencyKey"
      },
      {
        id: "smoke-gated-recovery-input",
        text: "env.WINDOWS_CONTROL_MCP_ENABLE_EXEC",
        requirement: "smoke must validate gated-tool recovery input hints for agent repair"
      }
    ]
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

const files = fileContracts.map((contract) => {
  const absolutePath = join(root, contract.path);
  const text = existsSync(absolutePath) ? readFileSync(absolutePath, "utf8").replace(/^\uFEFF/, "") : null;
  if (text === null) {
    addIssue("agent_readiness_file_missing", "Agent-readiness contract source file is missing.", {
      path: contract.path
    });
  }

  const markers = contract.markers.map((marker) => {
    const present = text === null ? false : text.includes(marker.text);
    if (!present && text !== null) {
      addIssue("agent_readiness_marker_missing", "Agent-readiness contract marker is missing.", {
        path: contract.path,
        marker: marker.id,
        requirement: marker.requirement
      });
    }
    return {
      id: marker.id,
      requirement: marker.requirement,
      present
    };
  });

  return {
    path: contract.path,
    markerCount: contract.markers.length,
    markers
  };
});

const result = {
  ok: issues.length === 0,
  projectRoot: root,
  requiredFileCount: fileContracts.length,
  requiredMarkerCount: fileContracts.reduce((count, contract) => count + contract.markers.length, 0),
  files,
  issueCount: issues.length,
  issues
};

console.log(JSON.stringify(result));

if (!result.ok) {
  process.exit(1);
}
