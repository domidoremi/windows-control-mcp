import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { spawnSync } from "node:child_process";
import { assertContractOutputShape } from "./contract-output-shape.mjs";

const root = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const scriptReferenceCheckPath = join(root, "scripts", "script-reference-check.mjs");
const tempDir = mkdtempSync(join(tmpdir(), "wcm-script-reference-check-"));
const tests = [];

function writeJson(path, value) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, JSON.stringify(value, null, 2), "utf8");
}

function writeText(path, text = "") {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, text, "utf8");
}

function setupRepo(name, mutate = () => {}) {
  const repoPath = join(tempDir, name);
  const packageJson = {
    name: "fixture",
    private: true,
    scripts: {
      "smoke": "node scripts/smoke.mjs",
      "check:client-config": "node scripts/check-client-config.mjs",
      "check:all": "corepack pnpm smoke",
      "build:workspace": "corepack pnpm -r --workspace-concurrency=1 --filter ./packages/* build",
      "install:dev": "powershell -NoProfile -ExecutionPolicy Bypass -File scripts/install-dev.ps1",
      "build:host": "dotnet build host/WindowsControl.Host/WindowsControl.Host.csproj -c Release --nologo",
      "chain:ok": "node scripts/smoke.mjs && node scripts/chained.mjs",
      "exec:ok": "corepack pnpm exec node scripts/exec-check.mjs",
      "exec:filter-path": "corepack pnpm --filter ./packages/core exec node scripts/package-filter-exec.mjs",
      "exec:filter-name": "corepack pnpm --filter @fixture/core exec node scripts/package-filter-name-exec.mjs",
      "exec:dir-short": "corepack pnpm -C packages/core exec node scripts/package-dir-exec.mjs",
      "exec:dir-long": "corepack pnpm --dir packages/core exec node scripts/package-dir-long-exec.mjs",
      "exec:dir-inline": "corepack pnpm --dir=packages/core exec node scripts/package-dir-inline-exec.mjs",
      "run:dir-short": "corepack pnpm -C packages/core package-check",
      "run:dir-long": "corepack pnpm --dir packages/core run package-check",
      "run:dir-inline": "corepack pnpm --dir=packages/core run package-check",
      "ps-command:node": "powershell -NoProfile -Command \"node scripts/powershell-command.mjs\"",
      "ps-command:file": "pwsh -NoProfile -Command \"& scripts/command-install.ps1\"",
      "test": "scripts\\go-test-native.cmd",
      "start:agent": "scripts\\windows-control-agent-native.cmd start"
    }
  };
  const files = [
    "scripts/smoke.mjs",
    "scripts/chained.mjs",
    "scripts/exec-check.mjs",
    "scripts/go-test-native.cmd",
    "scripts/powershell-command.mjs",
    "scripts/check-client-config.mjs",
    "scripts/install-dev.ps1",
    "scripts/command-install.ps1",
    "scripts/windows-control-agent-native.cmd",
    "host/WindowsControl.Host/WindowsControl.Host.csproj",
    "packages/core/scripts/package-check.mjs",
    "packages/core/scripts/package-exec.mjs",
    "packages/core/scripts/package-filter-exec.mjs",
    "packages/core/scripts/package-filter-name-exec.mjs",
    "packages/core/scripts/package-dir-exec.mjs",
    "packages/core/scripts/package-dir-long-exec.mjs",
    "packages/core/scripts/package-dir-inline-exec.mjs",
    "packages/core/scripts/package-command.mjs",
    "packages/core/scripts/package-build.mjs"
  ];
  const workspacePackages = {
    core: {
      name: "@fixture/core",
      private: false,
      scripts: {
        build: "node scripts/package-build.mjs",
        "workspace-only": "echo workspace-only",
        "package-check": "node scripts/package-check.mjs",
        "package-exec": "corepack pnpm exec node scripts/package-exec.mjs",
        "package-command": "powershell -NoProfile -Command \"node scripts/package-command.mjs\""
      }
    }
  };
  mutate({ packageJson, files, workspacePackages });
  writeJson(join(repoPath, "package.json"), packageJson);
  for (const [packageName, manifest] of Object.entries(workspacePackages)) {
    writeJson(join(repoPath, "packages", packageName, "package.json"), manifest);
  }
  for (const file of files) {
    writeText(join(repoPath, file));
  }
  return repoPath;
}

function runScriptReferenceCheck(repoPath) {
  const result = spawnSync(process.execPath, [scriptReferenceCheckPath, "--root", repoPath], {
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
    throw new Error(`script_reference_check_output_not_json: ${error instanceof Error ? error.message : String(error)}; stdout=${stdout}`);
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
  record("valid package script references pass", () => {
    const result = runScriptReferenceCheck(setupRepo("valid"));
    expect(result.status === 0, "expected valid script references status 0", { status: result.status, issues: result.json.issues });
    expect(result.json.checkedReferenceCount === 25, "expected root, filtered pnpm exec, pnpm cwd, inline pnpm cwd, PowerShell command, direct command wrappers, chained, Go test wrapper, and workspace package script references", result.json);
    expect(
      result.json.checkedReferences.some((reference) => reference.scriptName === "chain:ok" && reference.path === "scripts/chained.mjs"),
      "expected chained node script reference to be checked",
      result.json.checkedReferences
    );
    expect(
      result.json.checkedReferences.some((reference) => reference.scriptName === "exec:ok" && reference.path === "scripts/exec-check.mjs"),
      "expected root pnpm exec node script reference to be checked",
      result.json.checkedReferences
    );
    expect(
      result.json.checkedReferences.some((reference) => reference.scriptName === "exec:filter-path" && reference.path === "packages/core/scripts/package-filter-exec.mjs"),
      "expected filtered pnpm exec path script reference to be checked from the package directory",
      result.json.checkedReferences
    );
    expect(
      result.json.checkedReferences.some((reference) => reference.scriptName === "exec:filter-name" && reference.path === "packages/core/scripts/package-filter-name-exec.mjs"),
      "expected filtered pnpm exec package-name script reference to be checked from the package directory",
      result.json.checkedReferences
    );
    expect(
      result.json.checkedReferences.some((reference) => reference.scriptName === "exec:dir-short" && reference.path === "packages/core/scripts/package-dir-exec.mjs"),
      "expected pnpm -C exec script reference to be checked from the selected directory",
      result.json.checkedReferences
    );
    expect(
      result.json.checkedReferences.some((reference) => reference.scriptName === "exec:dir-long" && reference.path === "packages/core/scripts/package-dir-long-exec.mjs"),
      "expected pnpm --dir exec script reference to be checked from the selected directory",
      result.json.checkedReferences
    );
    expect(
      result.json.checkedReferences.some((reference) => reference.scriptName === "exec:dir-inline" && reference.path === "packages/core/scripts/package-dir-inline-exec.mjs"),
      "expected pnpm --dir= exec script reference to be checked from the selected directory",
      result.json.checkedReferences
    );
    expect(
      result.json.checkedReferences.some((reference) => reference.scriptName === "run:dir-short" && reference.kind === "package-script" && reference.scope === "package" && reference.packageDir === "core" && reference.script === "package-check"),
      "expected pnpm -C package script reference to be checked in package scope",
      result.json.checkedReferences
    );
    expect(
      result.json.checkedReferences.some((reference) => reference.scriptName === "run:dir-long" && reference.kind === "package-script" && reference.scope === "package" && reference.packageName === "@fixture/core" && reference.script === "package-check"),
      "expected pnpm --dir run package script reference to be checked in package scope",
      result.json.checkedReferences
    );
    expect(
      result.json.checkedReferences.some((reference) => reference.scriptName === "run:dir-inline" && reference.kind === "package-script" && reference.scope === "package" && reference.packageName === "@fixture/core" && reference.script === "package-check"),
      "expected pnpm --dir= run package script reference to be checked in package scope",
      result.json.checkedReferences
    );
    expect(
      result.json.checkedReferences.some((reference) => reference.scriptName === "ps-command:node" && reference.path === "scripts/powershell-command.mjs"),
      "expected PowerShell -Command node script reference to be checked",
      result.json.checkedReferences
    );
    expect(
      result.json.checkedReferences.some((reference) => reference.scriptName === "ps-command:file" && reference.path === "scripts/command-install.ps1"),
      "expected PowerShell -Command script file reference to be checked",
      result.json.checkedReferences
    );
    expect(
      result.json.checkedReferences.some((reference) => reference.scriptName === "test" && reference.path === "scripts/go-test-native.cmd"),
      "expected direct Go test wrapper reference to be checked",
      result.json.checkedReferences
    );
    expect(
      result.json.checkedReferences.some((reference) => reference.scriptName === "start:agent" && reference.path === "scripts/windows-control-agent-native.cmd"),
      "expected direct agent wrapper reference to be checked",
      result.json.checkedReferences
    );
    expect(
      result.json.checkedReferences.some((reference) => reference.scriptName === "packages/core:package-check" && reference.path === "packages/core/scripts/package-check.mjs"),
      "expected package-local script reference to be checked",
      result.json.checkedReferences
    );
    expect(
      result.json.checkedReferences.some((reference) => reference.scriptName === "packages/core:build" && reference.path === "packages/core/scripts/package-build.mjs"),
      "expected package-local build script reference to be checked",
      result.json.checkedReferences
    );
    expect(
      result.json.checkedReferences.some((reference) => reference.scriptName === "packages/core:package-exec" && reference.path === "packages/core/scripts/package-exec.mjs"),
      "expected package-local pnpm exec script reference to be checked",
      result.json.checkedReferences
    );
    expect(
      result.json.checkedReferences.some((reference) => reference.scriptName === "packages/core:package-command" && reference.path === "packages/core/scripts/package-command.mjs"),
      "expected package-local PowerShell -Command script reference to be checked",
      result.json.checkedReferences
    );
  });

  record("missing node script file fails", () => {
    const result = runScriptReferenceCheck(setupRepo("missing-node", ({ files }) => {
      files.splice(files.indexOf("scripts/smoke.mjs"), 1);
    }));
    expect(result.status !== 0, "expected missing node script failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("script_reference_missing"), "expected script_reference_missing", result.json.issues);
  });

  record("missing chained node script file fails", () => {
    const result = runScriptReferenceCheck(setupRepo("missing-chained-node", ({ files }) => {
      files.splice(files.indexOf("scripts/chained.mjs"), 1);
    }));
    expect(result.status !== 0, "expected missing chained node script failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("script_reference_missing"), "expected script_reference_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.scriptName === "chain:ok" && issue.path === "scripts/chained.mjs"),
      "expected chained missing script evidence",
      result.json.issues
    );
  });

  record("missing pnpm exec node script file fails", () => {
    const result = runScriptReferenceCheck(setupRepo("missing-pnpm-exec-node", ({ files }) => {
      files.splice(files.indexOf("scripts/exec-check.mjs"), 1);
    }));
    expect(result.status !== 0, "expected missing pnpm exec node script failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("script_reference_missing"), "expected script_reference_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.scriptName === "exec:ok" && issue.path === "scripts/exec-check.mjs"),
      "expected pnpm exec missing script evidence",
      result.json.issues
    );
  });

  record("missing filtered pnpm exec path node script file fails", () => {
    const result = runScriptReferenceCheck(setupRepo("missing-filtered-pnpm-exec-path-node", ({ files }) => {
      files.splice(files.indexOf("packages/core/scripts/package-filter-exec.mjs"), 1);
    }));
    expect(result.status !== 0, "expected missing filtered pnpm exec path node script failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("script_reference_missing"), "expected script_reference_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.scriptName === "exec:filter-path" && issue.path === "packages/core/scripts/package-filter-exec.mjs"),
      "expected filtered pnpm exec path missing script evidence",
      result.json.issues
    );
  });

  record("missing filtered pnpm exec package-name node script file fails", () => {
    const result = runScriptReferenceCheck(setupRepo("missing-filtered-pnpm-exec-name-node", ({ files }) => {
      files.splice(files.indexOf("packages/core/scripts/package-filter-name-exec.mjs"), 1);
    }));
    expect(result.status !== 0, "expected missing filtered pnpm exec package-name node script failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("script_reference_missing"), "expected script_reference_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.scriptName === "exec:filter-name" && issue.path === "packages/core/scripts/package-filter-name-exec.mjs"),
      "expected filtered pnpm exec package-name missing script evidence",
      result.json.issues
    );
  });

  record("missing pnpm -C exec node script file fails", () => {
    const result = runScriptReferenceCheck(setupRepo("missing-pnpm-dir-short-exec-node", ({ files }) => {
      files.splice(files.indexOf("packages/core/scripts/package-dir-exec.mjs"), 1);
    }));
    expect(result.status !== 0, "expected missing pnpm -C exec node script failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("script_reference_missing"), "expected script_reference_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.scriptName === "exec:dir-short" && issue.path === "packages/core/scripts/package-dir-exec.mjs"),
      "expected pnpm -C exec missing script evidence",
      result.json.issues
    );
  });

  record("missing pnpm --dir exec node script file fails", () => {
    const result = runScriptReferenceCheck(setupRepo("missing-pnpm-dir-long-exec-node", ({ files }) => {
      files.splice(files.indexOf("packages/core/scripts/package-dir-long-exec.mjs"), 1);
    }));
    expect(result.status !== 0, "expected missing pnpm --dir exec node script failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("script_reference_missing"), "expected script_reference_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.scriptName === "exec:dir-long" && issue.path === "packages/core/scripts/package-dir-long-exec.mjs"),
      "expected pnpm --dir exec missing script evidence",
      result.json.issues
    );
  });

  record("missing pnpm --dir= exec node script file fails", () => {
    const result = runScriptReferenceCheck(setupRepo("missing-pnpm-dir-inline-exec-node", ({ files }) => {
      files.splice(files.indexOf("packages/core/scripts/package-dir-inline-exec.mjs"), 1);
    }));
    expect(result.status !== 0, "expected missing pnpm --dir= exec node script failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("script_reference_missing"), "expected script_reference_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.scriptName === "exec:dir-inline" && issue.path === "packages/core/scripts/package-dir-inline-exec.mjs"),
      "expected pnpm --dir= exec missing script evidence",
      result.json.issues
    );
  });

  record("missing pnpm -C package script reference fails", () => {
    const result = runScriptReferenceCheck(setupRepo("missing-pnpm-dir-package-script", ({ workspacePackages }) => {
      delete workspacePackages.core.scripts["package-check"];
    }));
    expect(result.status !== 0, "expected missing pnpm -C package script failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_script_reference_missing"), "expected package_script_reference_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.scriptName === "run:dir-short" && issue.scope === "package" && issue.packageDir === "core" && issue.referencedScript === "package-check"),
      "expected pnpm -C package-script missing evidence",
      result.json.issues
    );
  });

  record("missing PowerShell command node script file fails", () => {
    const result = runScriptReferenceCheck(setupRepo("missing-powershell-command-node", ({ files }) => {
      files.splice(files.indexOf("scripts/powershell-command.mjs"), 1);
    }));
    expect(result.status !== 0, "expected missing PowerShell command node script failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("script_reference_missing"), "expected script_reference_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.scriptName === "ps-command:node" && issue.path === "scripts/powershell-command.mjs"),
      "expected PowerShell command node missing script evidence",
      result.json.issues
    );
  });

  record("missing PowerShell command script file fails", () => {
    const result = runScriptReferenceCheck(setupRepo("missing-powershell-command-file", ({ files }) => {
      files.splice(files.indexOf("scripts/command-install.ps1"), 1);
    }));
    expect(result.status !== 0, "expected missing PowerShell command script file failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("script_reference_missing"), "expected script_reference_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.scriptName === "ps-command:file" && issue.path === "scripts/command-install.ps1"),
      "expected PowerShell command file missing script evidence",
      result.json.issues
    );
  });

  record("missing chained PowerShell script file fails", () => {
    const result = runScriptReferenceCheck(setupRepo("missing-chained-powershell", ({ packageJson }) => {
      packageJson.scripts["chain:powershell"] = "node scripts/smoke.mjs && powershell -NoProfile -ExecutionPolicy Bypass -File scripts/chained-install.ps1";
    }));
    expect(result.status !== 0, "expected missing chained PowerShell script failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("script_reference_missing"), "expected script_reference_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.scriptName === "chain:powershell" && issue.path === "scripts/chained-install.ps1"),
      "expected chained PowerShell missing script evidence",
      result.json.issues
    );
  });

  record("missing chained dotnet project file fails", () => {
    const result = runScriptReferenceCheck(setupRepo("missing-chained-dotnet", ({ packageJson }) => {
      packageJson.scripts["chain:dotnet"] = "node scripts/smoke.mjs && dotnet build host/WindowsControl.Host/Missing.Host.csproj -c Release --nologo";
    }));
    expect(result.status !== 0, "expected missing chained dotnet project failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("script_reference_missing"), "expected script_reference_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.scriptName === "chain:dotnet" && issue.path === "host/WindowsControl.Host/Missing.Host.csproj"),
      "expected chained dotnet missing project evidence",
      result.json.issues
    );
  });

  record("missing PowerShell script file fails", () => {
    const result = runScriptReferenceCheck(setupRepo("missing-powershell", ({ files }) => {
      files.splice(files.indexOf("scripts/install-dev.ps1"), 1);
    }));
    expect(result.status !== 0, "expected missing PowerShell script failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("script_reference_missing"), "expected script_reference_missing", result.json.issues);
  });

  record("missing dotnet project file fails", () => {
    const result = runScriptReferenceCheck(setupRepo("missing-csproj", ({ files }) => {
      files.splice(files.indexOf("host/WindowsControl.Host/WindowsControl.Host.csproj"), 1);
    }));
    expect(result.status !== 0, "expected missing dotnet project failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("script_reference_missing"), "expected script_reference_missing", result.json.issues);
  });

  record("missing workspace package node script file fails", () => {
    const result = runScriptReferenceCheck(setupRepo("missing-workspace-node", ({ files }) => {
      files.splice(files.indexOf("packages/core/scripts/package-check.mjs"), 1);
    }));
    expect(result.status !== 0, "expected missing workspace node script failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("script_reference_missing"), "expected script_reference_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.scriptName === "packages/core:package-check" && issue.path === "packages/core/scripts/package-check.mjs"),
      "expected package-local missing script evidence",
      result.json.issues
    );
  });

  record("missing workspace package pnpm exec node script file fails", () => {
    const result = runScriptReferenceCheck(setupRepo("missing-workspace-pnpm-exec-node", ({ files }) => {
      files.splice(files.indexOf("packages/core/scripts/package-exec.mjs"), 1);
    }));
    expect(result.status !== 0, "expected missing workspace pnpm exec node script failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("script_reference_missing"), "expected script_reference_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.scriptName === "packages/core:package-exec" && issue.path === "packages/core/scripts/package-exec.mjs"),
      "expected package-local pnpm exec missing script evidence",
      result.json.issues
    );
  });

  record("missing workspace package PowerShell command node script file fails", () => {
    const result = runScriptReferenceCheck(setupRepo("missing-workspace-powershell-command-node", ({ files }) => {
      files.splice(files.indexOf("packages/core/scripts/package-command.mjs"), 1);
    }));
    expect(result.status !== 0, "expected missing workspace PowerShell command node script failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("script_reference_missing"), "expected script_reference_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.scriptName === "packages/core:package-command" && issue.path === "packages/core/scripts/package-command.mjs"),
      "expected package-local PowerShell command missing script evidence",
      result.json.issues
    );
  });

  record("missing package script reference fails", () => {
    const result = runScriptReferenceCheck(setupRepo("missing-package-script", ({ packageJson }) => {
      packageJson.scripts["check:all"] = "corepack pnpm check:missing";
    }));
    expect(result.status !== 0, "expected missing package script reference failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_script_reference_missing"), "expected package_script_reference_missing", result.json.issues);
  });

  record("root package script cannot borrow workspace-only script name", () => {
    const result = runScriptReferenceCheck(setupRepo("root-scope-missing", ({ packageJson }) => {
      packageJson.scripts["check:workspace-only"] = "corepack pnpm workspace-only";
    }));
    expect(result.status !== 0, "expected root-scope missing package script failure", { status: result.status, issues: result.json.issues });
    const issue = result.json.issues.find((entry) => entry.code === "package_script_reference_missing");
    expect(Boolean(issue), "expected package_script_reference_missing", result.json.issues);
    expect(issue.scope === "root", "expected root scope issue", issue);
    expect(issue.existsInWorkspace === true, "expected evidence that workspace script exists but root script does not", issue);
  });

  record("outside root script reference fails", () => {
    const result = runScriptReferenceCheck(setupRepo("outside-root", ({ packageJson }) => {
      packageJson.scripts.smoke = "node ../outside.mjs";
    }));
    expect(result.status !== 0, "expected outside root script reference failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("script_reference_outside_root"), "expected script_reference_outside_root", result.json.issues);
  });

  record("outside root pnpm working directory fails", () => {
    const result = runScriptReferenceCheck(setupRepo("outside-root-pnpm-dir", ({ packageJson }) => {
      packageJson.scripts["exec:outside-dir"] = "corepack pnpm -C ../outside exec node scripts/exec-check.mjs";
    }));
    expect(result.status !== 0, "expected outside root pnpm working directory failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("pnpm_dir_outside_root"), "expected pnpm_dir_outside_root", result.json.issues);
  });

  record("outside root inline pnpm working directory fails", () => {
    const result = runScriptReferenceCheck(setupRepo("outside-root-pnpm-dir-inline", ({ packageJson }) => {
      packageJson.scripts["exec:outside-dir-inline"] = "corepack pnpm --dir=../outside exec node scripts/exec-check.mjs";
    }));
    expect(result.status !== 0, "expected outside root inline pnpm working directory failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("pnpm_dir_outside_root"), "expected pnpm_dir_outside_root", result.json.issues);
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
