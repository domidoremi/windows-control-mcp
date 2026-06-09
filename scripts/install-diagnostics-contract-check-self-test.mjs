import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { spawnSync } from "node:child_process";
import { assertContractOutputShape } from "./contract-output-shape.mjs";

const root = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const installDiagnosticsCheckPath = join(root, "scripts", "install-diagnostics-contract-check.mjs");
const tempDir = mkdtempSync(join(tmpdir(), "wcm-install-diagnostics-contract-"));
const tests = [];

const completeSmokeText = [
  "const check = { configStatus: \"configured\" };",
  "console.log('install-dev.ps1');",
  "console.log('uninstall-dev.ps1');",
  "console.log('check-client-config.ps1');",
  "console.log('check-client-config.mjs');",
  "console.log('agent-session-diagnostics.mjs');",
  "console.log('clientTarget');",
  "console.log('sessionReloadRequired');",
  "console.log('codex-toml');",
  "console.log('runtimeProcessStatus');",
  "console.log('sessionReadinessStatus');",
  "console.log('processPreviewLimit');",
  "console.log('runtimeProcessListTruncated');",
  "console.log('launcherProcessListTruncated');",
  "console.log('warningCount');",
  "console.log('duplicate_runtime_processes_observed');",
  "console.log('currentSessionToolListInspected');",
  "console.log('--client-tool-list-json');",
  "console.log('client-surface-required-tools-observed');",
  "console.log('currentSessionToolListRequiredTools');",
  "console.log('currentSessionToolListMissingTools');",
  "console.log('currentSessionToolListNamespaceObserved');",
  "assert.equal(check.configStatus, \"configured\");",
  "assert.notEqual(result.code, 0);",
  "console.log('\"go-command-unresolved\"');",
  "console.log('\"missing-config\"');",
  "console.log('\"missing-entry\"');",
  "console.log('\"parse-error\"');",
  "console.log('\"old_client_source_path\"');",
  "console.log('\"profile_invalid\"');",
  "console.log('\"host_transport_invalid\"');",
  "console.log('\"profile_mismatch\"');",
  "console.log('\"host_transport_mismatch\"');",
  "console.log('\"server-missing\"');",
  "console.log('\"server-entry-invalid\"');",
  "console.log('\"restore-native-launcher\"');"
].join("\n");

function writeText(path, text) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, text, "utf8");
}

function setupRepo(name, smokeText = completeSmokeText) {
  const repoPath = join(tempDir, name);
  writeText(join(repoPath, "scripts", "install-rollback-smoke.mjs"), smokeText);
  return repoPath;
}

function runInstallDiagnosticsCheck(repoPath) {
  const result = spawnSync(process.execPath, [installDiagnosticsCheckPath, "--root", repoPath], {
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
    throw new Error(`install_diagnostics_check_output_not_json: ${error instanceof Error ? error.message : String(error)}; stdout=${stdout}`);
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
  record("complete install diagnostics contract passes", () => {
    const result = runInstallDiagnosticsCheck(setupRepo("valid"));
    expect(result.status === 0, "expected complete install diagnostics contract status 0", { status: result.status, issues: result.json.issues });
    expect(result.json.requiredMarkerCount === 35, "expected thirty-five required install diagnostics markers", result.json);
  });

  record("missing install rollback smoke script fails", () => {
    const repoPath = join(tempDir, "missing-script");
    mkdirSync(repoPath, { recursive: true });
    const result = runInstallDiagnosticsCheck(repoPath);
    expect(result.status !== 0, "expected missing install rollback smoke script failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("install_rollback_smoke_missing"), "expected install_rollback_smoke_missing", result.json.issues);
  });

  record("missing server-entry-invalid diagnostics marker fails", () => {
    const result = runInstallDiagnosticsCheck(setupRepo("missing-server-entry-invalid", completeSmokeText.replace("\"server-entry-invalid\"", "\"server-entry-missing\"")));
    expect(result.status !== 0, "expected missing server-entry-invalid marker failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("install_diagnostics_marker_missing"), "expected install_diagnostics_marker_missing", result.json.issues);
    expect(result.json.issues.some((issue) => issue.marker === "server-entry-invalid"), "expected server-entry-invalid marker issue", result.json.issues);
  });

  record("missing client target diagnostics marker fails", () => {
    const result = runInstallDiagnosticsCheck(setupRepo("missing-client-target", completeSmokeText.replace("clientTarget", "clientConfigTarget")));
    expect(result.status !== 0, "expected missing client target marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "client-target"), "expected client-target marker issue", result.json.issues);
  });

  record("missing codex toml diagnostics marker fails", () => {
    const result = runInstallDiagnosticsCheck(setupRepo("missing-codex-toml", completeSmokeText.replace("codex-toml", "mcp-json-only")));
    expect(result.status !== 0, "expected missing codex toml marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "codex-toml-target"), "expected codex-toml-target marker issue", result.json.issues);
  });

  record("missing agent session diagnostics marker fails", () => {
    const result = runInstallDiagnosticsCheck(setupRepo("missing-agent-session", completeSmokeText.replace("agent-session-diagnostics.mjs", "client-session-diagnostics.mjs")));
    expect(result.status !== 0, "expected missing agent session diagnostics marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "agent-session-diagnostics"), "expected agent-session-diagnostics marker issue", result.json.issues);
  });

  record("missing session readiness marker fails", () => {
    const result = runInstallDiagnosticsCheck(setupRepo("missing-session-readiness", completeSmokeText.replace("sessionReadinessStatus", "sessionStatus")));
    expect(result.status !== 0, "expected missing session readiness marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "session-readiness-status"), "expected session-readiness-status marker issue", result.json.issues);
  });

  record("missing warning count marker fails", () => {
    const result = runInstallDiagnosticsCheck(setupRepo("missing-warning-count", completeSmokeText.replace("warningCount", "noticeCount")));
    expect(result.status !== 0, "expected missing warning count marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "warning-count"), "expected warning-count marker issue", result.json.issues);
  });

  record("missing process preview limit marker fails", () => {
    const result = runInstallDiagnosticsCheck(setupRepo("missing-process-preview-limit", completeSmokeText.replace("processPreviewLimit", "processLimit")));
    expect(result.status !== 0, "expected missing process preview limit marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "process-preview-limit"), "expected process-preview-limit marker issue", result.json.issues);
  });

  record("missing runtime process truncation marker fails", () => {
    const result = runInstallDiagnosticsCheck(setupRepo("missing-runtime-truncation", completeSmokeText.replace("runtimeProcessListTruncated", "runtimeProcessListBounded")));
    expect(result.status !== 0, "expected missing runtime process truncation marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "runtime-process-list-truncated"), "expected runtime-process-list-truncated marker issue", result.json.issues);
  });

  record("missing launcher process truncation marker fails", () => {
    const result = runInstallDiagnosticsCheck(setupRepo("missing-launcher-truncation", completeSmokeText.replace("launcherProcessListTruncated", "launcherProcessListBounded")));
    expect(result.status !== 0, "expected missing launcher process truncation marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "launcher-process-list-truncated"), "expected launcher-process-list-truncated marker issue", result.json.issues);
  });

  record("missing duplicate runtime marker fails", () => {
    const result = runInstallDiagnosticsCheck(setupRepo("missing-duplicate-runtime", completeSmokeText.replace("duplicate_runtime_processes_observed", "multiple_runtime_processes_seen")));
    expect(result.status !== 0, "expected missing duplicate runtime marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "duplicate-runtime-process"), "expected duplicate-runtime-process marker issue", result.json.issues);
  });

  record("missing client surface tool-list marker fails", () => {
    const result = runInstallDiagnosticsCheck(setupRepo("missing-client-surface-tool-list", completeSmokeText.replace("--client-tool-list-json", "--client-tools-json")));
    expect(result.status !== 0, "expected missing client surface tool-list marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "client-tool-list-input"), "expected client-tool-list-input marker issue", result.json.issues);
  });

  record("missing strict nonzero marker fails", () => {
    const result = runInstallDiagnosticsCheck(setupRepo("missing-strict-nonzero", completeSmokeText.replace("assert.notEqual(result.code, 0);", "assert.equal(result.code, 0);")));
    expect(result.status !== 0, "expected missing strict nonzero marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "strict-nonzero"), "expected strict-nonzero marker issue", result.json.issues);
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
