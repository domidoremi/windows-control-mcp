import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { spawnSync } from "node:child_process";
import { assertContractOutputShape } from "./contract-output-shape.mjs";

const root = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const agentReadinessCheckPath = join(root, "scripts", "agent-readiness-check.mjs");
const tempDir = mkdtempSync(join(tmpdir(), "wcm-agent-readiness-contract-"));
const tests = [];

const completeFiles = new Map([
  ["packages/core/src/tool-catalog.ts", [
    "\"health\"",
    "\"capabilities.list\"",
    "\"provider.health\"",
    "const evidenceLevelSchema",
    "const maxOutputTokensSchema",
    "expectedPlanId: { type: \"string\" }",
    "idempotencyKey: { type: \"string\" }",
    "\"exec.run\"",
    "\"workflow.run\""
  ].join("\n")],
  ["packages/core/src/runtime.ts", [
    "agentAutoStart: false",
    "policyManifest: buildPolicyManifest",
    "Use capabilities.list or tools/list to inspect supported tools.",
    "Check provider.health for diagnostics.",
    "nextEvidenceLevel",
    "nextInputPath"
  ].join("\n")],
  ["packages/core/src/result.ts", [
    "summary.recoverySummary",
    "\"nextTool\"",
    "\"nextEvidenceLevel\"",
    "\"nextInputPath\""
  ].join("\n")],
  ["packages/mcp/src/server.ts", [
    "structuredContent",
    "outputBudget",
    "normalizeEvidenceLevel",
    "maxOutputTokens",
    "annotations"
  ].join("\n")],
  ["packages/mcp/test/catalog.test.ts", [
    "mcp summary evidence level omits bulky data while debug preserves it",
    "mcp server applies maxOutputTokens from tool arguments",
    "mcp server annotations reflect tool risk for visible profile tools",
    "mcp summary evidence level exposes scalar provider diagnostic input hints",
    "mcp summary evidence level keeps workflow plan gate compact",
    "mcp summary evidence level keeps workflow replay compact"
  ].join("\n")],
  ["scripts/smoke.mjs", [
    "StdioClientTransport",
    "async function mcpAgentDecisionSmoke()",
    "mcp-agent-decision-smoke-ok",
    "outputBudget",
    "maxOutputTokens",
    "agentAutoStart",
    "dryRun: true",
    "idempotencyKey: \"agent-decision-preview\"",
    "env.WINDOWS_CONTROL_MCP_ENABLE_EXEC"
  ].join("\n")]
]);

function writeText(path, text) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, text, "utf8");
}

function setupRepo(name, mutate = () => {}) {
  const repoPath = join(tempDir, name);
  const files = new Map(completeFiles);
  mutate(files);
  for (const [filePath, text] of files) {
    writeText(join(repoPath, filePath), text);
  }
  return repoPath;
}

function runAgentReadinessCheck(repoPath) {
  const result = spawnSync(process.execPath, [agentReadinessCheckPath, "--root", repoPath], {
    cwd: root,
    encoding: "utf8",
    windowsHide: true
  });
  if (result.error) {
    throw result.error;
  }
  const stdout = String(result.stdout ?? "").trim();
  let json = null;
  try {
    json = JSON.parse(stdout);
  } catch (error) {
    throw new Error(`agent_readiness_check_output_not_json: ${error instanceof Error ? error.message : String(error)}; stdout=${stdout}`);
  }
  const output = {
    status: result.status ?? 1,
    json
  };
  assertContractOutputShape(output, expect);
  return output;
}

function expect(condition, message, details = {}) {
  if (!condition) {
    const error = new Error(message);
    error.details = details;
    throw error;
  }
}

function issueCodes(result) {
  return Array.isArray(result.json.issues) ? result.json.issues.map((issue) => issue.code) : [];
}

function record(name, run) {
  try {
    run();
    tests.push({ name, ok: true });
  } catch (error) {
    tests.push({
      name,
      ok: false,
      message: error instanceof Error ? error.message : String(error),
      details: error?.details ?? null
    });
  }
}

try {
  record("complete agent readiness contract passes", () => {
    const result = runAgentReadinessCheck(setupRepo("valid"));
    expect(result.status === 0, "expected complete agent readiness contract status 0", { status: result.status, issues: result.json.issues });
    expect(result.json.requiredFileCount === 6, "expected six required files", result.json);
    expect(result.json.requiredMarkerCount === 39, "expected thirty-nine required markers", result.json);
  });

  record("missing tool catalog source fails", () => {
    const result = runAgentReadinessCheck(setupRepo("missing-tool-catalog", (files) => {
      files.delete("packages/core/src/tool-catalog.ts");
    }));
    expect(result.status !== 0, "expected missing tool catalog failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("agent_readiness_file_missing"), "expected agent_readiness_file_missing", result.json.issues);
  });

  record("missing response control marker fails", () => {
    const result = runAgentReadinessCheck(setupRepo("missing-response-control", (files) => {
      files.set("packages/core/src/tool-catalog.ts", files.get("packages/core/src/tool-catalog.ts").replace("const maxOutputTokensSchema", "const outputSizeSchema"));
    }));
    expect(result.status !== 0, "expected response control marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "response-control-output-budget"), "expected response-control-output-budget marker issue", result.json.issues);
  });

  record("missing runtime discovery hint fails", () => {
    const result = runAgentReadinessCheck(setupRepo("missing-runtime-discovery-hint", (files) => {
      files.set("packages/core/src/runtime.ts", files.get("packages/core/src/runtime.ts").replace("Use capabilities.list or tools/list to inspect supported tools.", "Inspect supported tools."));
    }));
    expect(result.status !== 0, "expected runtime discovery hint failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "unknown-tool-discovery-hint"), "expected unknown-tool-discovery-hint marker issue", result.json.issues);
  });

  record("missing summary nextTool marker fails", () => {
    const result = runAgentReadinessCheck(setupRepo("missing-summary-next-tool-marker", (files) => {
      files.set("packages/core/src/result.ts", files.get("packages/core/src/result.ts").replace("\"nextTool\"", "\"nextActionTool\""));
    }));
    expect(result.status !== 0, "expected summary nextTool marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "summary-next-tool"), "expected summary-next-tool marker issue", result.json.issues);
  });

  record("missing mcp adapter output budget marker fails", () => {
    const result = runAgentReadinessCheck(setupRepo("missing-mcp-output-budget", (files) => {
      files.set("packages/mcp/src/server.ts", files.get("packages/mcp/src/server.ts").replace("outputBudget", "outputSummary"));
    }));
    expect(result.status !== 0, "expected MCP output budget marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "mcp-output-budget-schema"), "expected mcp-output-budget-schema marker issue", result.json.issues);
  });

  record("missing unit recovery marker fails", () => {
    const result = runAgentReadinessCheck(setupRepo("missing-unit-recovery-marker", (files) => {
      files.set("packages/mcp/test/catalog.test.ts", files.get("packages/mcp/test/catalog.test.ts").replace("mcp summary evidence level exposes scalar provider diagnostic input hints", "mcp provider diagnostics are tested"));
    }));
    expect(result.status !== 0, "expected unit recovery marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "unit-provider-diagnostic-recovery"), "expected unit-provider-diagnostic-recovery marker issue", result.json.issues);
  });

  record("missing smoke plan marker fails", () => {
    const result = runAgentReadinessCheck(setupRepo("missing-smoke-plan-marker", (files) => {
      files.set("scripts/smoke.mjs", files.get("scripts/smoke.mjs").replace("dryRun: true", "dryRun: false"));
    }));
    expect(result.status !== 0, "expected smoke plan marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "smoke-plan-first-action"), "expected smoke-plan-first-action marker issue", result.json.issues);
  });

  record("missing agent decision smoke marker fails", () => {
    const result = runAgentReadinessCheck(setupRepo("missing-agent-decision-smoke-marker", (files) => {
      files.set("scripts/smoke.mjs", files.get("scripts/smoke.mjs").replace("mcpAgentDecisionSmoke", "mcpClientSmoke"));
    }));
    expect(result.status !== 0, "expected agent decision smoke marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "smoke-agent-decision-flow"), "expected smoke-agent-decision-flow marker issue", result.json.issues);
  });
} finally {
  rmSync(tempDir, { recursive: true, force: true });
}

const result = {
  ok: tests.every((test) => test.ok),
  testCount: tests.length,
  tests
};

console.log(JSON.stringify(result));

if (!result.ok) {
  process.exit(1);
}
