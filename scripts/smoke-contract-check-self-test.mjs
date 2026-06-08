import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { spawnSync } from "node:child_process";
import { assertContractOutputShape } from "./contract-output-shape.mjs";

const root = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const smokeContractCheckPath = join(root, "scripts", "smoke-contract-check.mjs");
const tempDir = mkdtempSync(join(tmpdir(), "wcm-smoke-contract-check-"));
const tests = [];

const completeSmokeText = [
  "import { StdioClientTransport } from '@modelcontextprotocol/sdk/client/stdio.js';",
  "function assertToolResultOutputSchema() {}",
  "async function mcpStdioSmoke() {",
  "  console.log('windows-control-mcp/capability');",
  "  console.log('readOnlyHint');",
  "  console.log('structuredContent');",
  "  console.log('missing.tool');",
  "  console.log('validationReason');",
  "  console.log('capability_disabled');",
  "}",
  "async function mcpAgentDecisionSmoke() {",
  "  console.log('mcp-agent-decision-smoke-ok');",
  "  console.log('idempotencyKey: \"agent-decision-preview\"');",
  "}",
  "async function mcpStdioFullAutoSmoke() {",
  "  console.log('mcp-full-auto');",
  "}",
  "async function agentLifecycleSmoke() {}"
].join("\n");

const completeCatalogTestText = [
  "test('mcp server reports adapter failures', async () => {",
  "  server.onerror = () => {};",
  "  assert.equal(payload.error?.code, 'internal_error');",
  "});",
  "test('mcp server reports unknown tools', async () => {",
  "  assert.equal(payload.error?.nextAction, 'Use capabilities.list or tools/list to inspect supported tools.');",
  "});",
  "test('mcp server reports schema failures', async () => {",
  "  assert.equal(payload.evidence?.validationReason, 'required');",
  "});"
].join("\n");

function writeText(path, text) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, text, "utf8");
}

function setupRepo(name, smokeText = completeSmokeText, catalogTestText = completeCatalogTestText) {
  const repoPath = join(tempDir, name);
  if (smokeText !== null) {
    writeText(join(repoPath, "scripts", "smoke.mjs"), smokeText);
  }
  if (catalogTestText !== null) {
    writeText(join(repoPath, "packages", "mcp", "test", "catalog.test.ts"), catalogTestText);
  }
  return repoPath;
}

function runSmokeContractCheck(repoPath) {
  const result = spawnSync(process.execPath, [smokeContractCheckPath, "--root", repoPath], {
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
    throw new Error(`smoke_contract_check_output_not_json: ${error instanceof Error ? error.message : String(error)}; stdout=${stdout}`);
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
  record("complete smoke contract passes", () => {
    const result = runSmokeContractCheck(setupRepo("valid"));
    expect(result.status === 0, "expected complete smoke contract status 0", { status: result.status, issues: result.json.issues });
    expect(result.json.requiredMarkerCount === 15, "expected fifteen required smoke markers", result.json);
    expect(result.json.requiredCatalogTestMarkerCount === 4, "expected four required catalog test markers", result.json);
  });

  record("missing smoke script fails", () => {
    const result = runSmokeContractCheck(setupRepo("missing-script", null));
    expect(result.status !== 0, "expected missing smoke script failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("smoke_script_missing"), "expected smoke_script_missing", result.json.issues);
  });

  record("missing stdio marker fails", () => {
    const result = runSmokeContractCheck(setupRepo("missing-stdio", completeSmokeText.replace("StdioClientTransport", "ClientTransport")));
    expect(result.status !== 0, "expected missing stdio marker failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("smoke_contract_marker_missing"), "expected smoke_contract_marker_missing", result.json.issues);
    expect(result.json.issues.some((issue) => issue.marker === "stdio-client-transport"), "expected stdio-client-transport marker issue", result.json.issues);
  });

  record("missing structured content marker fails", () => {
    const result = runSmokeContractCheck(setupRepo("missing-structured-content", completeSmokeText.replace("structuredContent", "textOnly")));
    expect(result.status !== 0, "expected missing structured content marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "structured-content-parity"), "expected structured-content-parity marker issue", result.json.issues);
  });

  record("missing agent decision smoke marker fails", () => {
    const result = runSmokeContractCheck(setupRepo("missing-agent-decision", completeSmokeText.replace("mcpAgentDecisionSmoke", "mcpClientSmoke")));
    expect(result.status !== 0, "expected missing agent decision smoke marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "agent-decision-stdio-smoke"), "expected agent-decision-stdio-smoke marker issue", result.json.issues);
  });

  record("missing annotations marker fails", () => {
    const result = runSmokeContractCheck(setupRepo("missing-annotations", completeSmokeText.replace("readOnlyHint", "annotationHint")));
    expect(result.status !== 0, "expected missing annotations marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "tools-list-annotations"), "expected tools-list-annotations marker issue", result.json.issues);
  });

  record("missing catalog test file fails", () => {
    const result = runSmokeContractCheck(setupRepo("missing-catalog-test", completeSmokeText, null));
    expect(result.status !== 0, "expected missing catalog test failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("mcp_catalog_test_missing"), "expected mcp_catalog_test_missing", result.json.issues);
  });

  record("missing internal error unit marker fails", () => {
    const result = runSmokeContractCheck(setupRepo("missing-internal-error-unit-marker", completeSmokeText, completeCatalogTestText.replace("internal_error", "adapter_error")));
    expect(result.status !== 0, "expected missing internal error unit marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "adapter-internal-error"), "expected adapter-internal-error marker issue", result.json.issues);
  });

  record("missing onerror unit marker fails", () => {
    const result = runSmokeContractCheck(setupRepo("missing-onerror-unit-marker", completeSmokeText, completeCatalogTestText.replace("server.onerror", "server.onError")));
    expect(result.status !== 0, "expected missing onerror unit marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "adapter-onerror-reporting"), "expected adapter-onerror-reporting marker issue", result.json.issues);
  });

  record("missing unknown-tool nextAction unit marker fails", () => {
    const result = runSmokeContractCheck(setupRepo("missing-unknown-tool-next-action-unit-marker", completeSmokeText, completeCatalogTestText.replace("Use capabilities.list or tools/list", "Inspect available tools")));
    expect(result.status !== 0, "expected missing unknown-tool nextAction unit marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "unknown-tool-next-action"), "expected unknown-tool-next-action marker issue", result.json.issues);
  });

  record("missing schema validation evidence unit marker fails", () => {
    const result = runSmokeContractCheck(setupRepo("missing-schema-validation-evidence-unit-marker", completeSmokeText, completeCatalogTestText.replace("validationReason", "validationDetail")));
    expect(result.status !== 0, "expected missing schema validation evidence unit marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "schema-validation-evidence"), "expected schema-validation-evidence marker issue", result.json.issues);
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
