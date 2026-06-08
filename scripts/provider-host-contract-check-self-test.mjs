import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { assertContractOutputShape } from "./contract-output-shape.mjs";

const root = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const providerHostCheckPath = join(root, "scripts", "provider-host-contract-check.mjs");
const tempDir = mkdtempSync(join(tmpdir(), "wcm-provider-host-contract-"));
const tests = [];

const completeFiles = {
  "packages/core/src/provider-diagnostics.ts": [
    "DIRECT_PROVIDER_HEALTH_TARGETS",
    "createProviderHealthBaseStatuses",
    "createProviderActionHint",
    "action: \"build-host-probe\"",
    "action: \"configure-endpoint\"",
    "action: \"enable-provider-or-mock\"",
    "providerHealthTargets(provider",
    "nextDiagnosticTool: \"provider.health\""
  ].join("\n"),
  "packages/core/src/windows-host-status.ts": [
    "WINDOWS_HOST_STATUSES",
    "windowsHostStatusFromTransportError",
    "windowsHostStatusEvidence",
    "windowsHostErrorEvidence",
    "createWindowsHostProviderStatus",
    "WINDOWS_CONTROL_MCP_HOST_TRANSPORT ?? \"named-pipe\""
  ].join("\n"),
  "packages/core/src/runtime.ts": [
    "private async providerHealth",
    "createProviderHealthBaseStatuses({",
    "attachProviderActionHints(baseStatuses, this.env)",
    "summarizeProviderHealth(statuses, requestedProviders)",
    "providerHealthRecoveryHint(result.provider, failedStepTool",
    "provider: \"capture-router\"",
    "captureReliable: false,",
    "fallbackRequired: true",
    "private async captureWithBestProvider",
    "private async maaProviderStatus"
  ].join("\n"),
  "packages/core/test/catalog.test.ts": [
    "test(\"summary evidence level exposes compact provider health issue counts\", async () => {});",
    "test(\"provider diagnostics summarize provider.health data and warnings\", () => {});",
    "test(\"provider diagnostics map failures to provider.health inputs\", () => {});",
    "automationFailureRetryClass(\"inspect-step-results\", \"provider_unavailable\")",
    "test(\"UIA targets without a window scope do not claim reliable capture evidence\", async () => {});",
    "test(\"automation.step exposes provider-health retry hints for provider failures\", async () => {});",
    "windowsHostActionFailure"
  ].join("\n"),
  "packages/mcp/test/catalog.test.ts": [
    "test(\"mcp summary evidence level exposes scalar provider diagnostic input hints\", async () => {});",
    "assert.equal(recoverySummary.nextDiagnosticTool, \"provider.health\");",
    "assert.equal(summaryAction.captureReliable, false);"
  ].join("\n"),
  "scripts/host-exec-probe-smoke.mjs": [
    "host-health-ok",
    "host-screenshot-ok",
    "fallbackRequired, true"
  ].join("\n"),
  "scripts/host-named-pipe-smoke.mjs": [
    "serve-named-pipe",
    "host-named-pipe-smoke-ok"
  ].join("\n"),
  "scripts/desktop-diagnostics-smoke.mjs": [
    "desktop-diagnostics-provider-hint-ok",
    "desktop-diagnostics-provider-health-ok",
    "assertWindowsHostEvidence"
  ].join("\n"),
  "scripts/uia-action-smoke.mjs": [
    "uia-smoke-window-ready",
    "action.click"
  ].join("\n"),
  "scripts/minimized-window-smoke.mjs": [
    "minimized-capture-policy-ok",
    "minimized-window-focus-preflight-ok",
    "minimized-window-restore-ok"
  ].join("\n"),
  "scripts/dom-provider-smoke.mjs": [
    "dom-health-ok",
    "dom-capture-ok",
    "validation_failed"
  ].join("\n"),
  "scripts/maa-provider-smoke.mjs": [
    "maa-health-ok",
    "maa-pipeline-risk-block-ok",
    "WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION"
  ].join("\n"),
  "scripts/maa-native-health-smoke.mjs": [
    "maa-native-health-ok",
    "nativeLoaded"
  ].join("\n"),
  "scripts/maa-native-win32-smoke.mjs": [
    "maa-native-capture-ok",
    "maa-native-click-permission-boundary-ok",
    "maa-native-capture-contained-failure-ok"
  ].join("\n")
};

function writeText(path, text) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, text, "utf8");
}

function setupRepo(name, mutate = (files) => files) {
  const repoPath = join(tempDir, name);
  const files = mutate({ ...completeFiles });
  for (const [file, text] of Object.entries(files)) {
    writeText(join(repoPath, file), text);
  }
  return repoPath;
}

function runProviderHostCheck(repoPath) {
  const result = spawnSync(process.execPath, [providerHostCheckPath, "--root", repoPath], {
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
    throw new Error(`provider_host_contract_check_output_not_json: ${error instanceof Error ? error.message : String(error)}; stdout=${stdout}`);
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
  record("complete provider host contract passes", () => {
    const result = runProviderHostCheck(setupRepo("valid"));
    expect(result.status === 0, "expected complete provider host contract status 0", { status: result.status, issues: result.json.issues });
    expect(result.json.requiredMarkerCount === 58, "expected fifty-eight provider/host markers", result.json);
  });

  record("missing provider diagnostics source fails", () => {
    const result = runProviderHostCheck(setupRepo("missing-provider-diagnostics", (files) => {
      delete files["packages/core/src/provider-diagnostics.ts"];
      return files;
    }));
    expect(result.status !== 0, "expected missing provider diagnostics source failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("provider_host_contract_file_missing"), "expected provider_host_contract_file_missing", result.json.issues);
  });

  record("missing runtime provider health marker fails", () => {
    const result = runProviderHostCheck(setupRepo("missing-runtime-provider-health", (files) => ({
      ...files,
      "packages/core/src/runtime.ts": files["packages/core/src/runtime.ts"].replace("private async providerHealth", "private async providerStatus")
    })));
    expect(result.status !== 0, "expected missing runtime provider health marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "runtime-provider-health-tool"), "expected runtime-provider-health-tool marker issue", result.json.issues);
  });

  record("missing named-pipe smoke marker fails", () => {
    const result = runProviderHostCheck(setupRepo("missing-named-pipe-smoke", (files) => ({
      ...files,
      "scripts/host-named-pipe-smoke.mjs": files["scripts/host-named-pipe-smoke.mjs"].replace("host-named-pipe-smoke-ok", "named-pipe-ok")
    })));
    expect(result.status !== 0, "expected missing named-pipe smoke marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "host-named-pipe-ok"), "expected host-named-pipe-ok marker issue", result.json.issues);
  });

  record("missing MCP provider diagnostic hint marker fails", () => {
    const result = runProviderHostCheck(setupRepo("missing-mcp-diagnostic-hint", (files) => ({
      ...files,
      "packages/mcp/test/catalog.test.ts": files["packages/mcp/test/catalog.test.ts"].replace("provider.health", "provider.status")
    })));
    expect(result.status !== 0, "expected missing MCP provider diagnostic marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "mcp-provider-diagnostic-hints" || issue.marker === "mcp-provider-health-next-tool"), "expected MCP provider diagnostic marker issue", result.json.issues);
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
