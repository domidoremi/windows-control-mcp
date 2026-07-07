import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { assertContractOutputShape } from "./contract-output-shape.mjs";

const root = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const workspaceCheckPath = join(root, "scripts", "workspace-check.mjs");
const tempDir = mkdtempSync(join(tmpdir(), "wcm-workspace-contract-"));
const tests = [];

const completeFiles = {
  rootPackage: {
    name: "windows-control-mcp-workspace",
    version: "0.1.0",
    private: true,
    type: "module",
    packageManager: "pnpm@10.12.1",
    engines: {
      node: ">=22 <25"
    },
    scripts: {
      build: "scripts\\go-build-native.cmd",
      test: "scripts\\go-test-native.cmd"
    },
    devDependencies: {
      "@modelcontextprotocol/sdk": "1.29.0"
    }
  },
  packageManifest: {
    name: "@windows-control-mcp/core",
    version: "0.1.0",
    private: true,
    type: "module",
    engines: {
      node: ">=22 <25"
    },
    repository: {
      type: "git",
      url: "https://github.com/domidoremi/windows-control-mcp.git",
      directory: "packages/core"
    }
  },
  workspaceText: "packages:\n  - \"packages/*\"\n"
};

function writeJson(path, value) {
  writeText(path, `${JSON.stringify(value, null, 2)}\n`);
}

function writeText(path, text) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, text, "utf8");
}

function setupWorkspace(name, mutate = (files) => files) {
  const repoPath = join(tempDir, name);
  const files = mutate({
    rootPackage: structuredClone(completeFiles.rootPackage),
    packageManifest: structuredClone(completeFiles.packageManifest),
    workspaceText: completeFiles.workspaceText,
    extraFiles: {}
  });
  writeJson(join(repoPath, "package.json"), files.rootPackage);
  writeText(join(repoPath, "pnpm-lock.yaml"), "lockfileVersion: '9.0'\n");
  writeText(join(repoPath, "pnpm-workspace.yaml"), files.workspaceText);
  writeJson(join(repoPath, "packages", "core", "package.json"), files.packageManifest);
  for (const [path, text] of Object.entries(files.extraFiles ?? {})) {
    writeText(join(repoPath, path), text);
  }
  return repoPath;
}

function runWorkspaceCheck(repoPath) {
  const result = spawnSync(process.execPath, [workspaceCheckPath, "--root", repoPath], {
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
    throw new Error(`workspace_check_output_not_json: ${error instanceof Error ? error.message : String(error)}; stdout=${stdout}`);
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
  record("complete Go-native workspace contract passes", () => {
    const result = runWorkspaceCheck(setupWorkspace("valid"));
    expect(result.status === 0, "expected valid workspace status 0", { status: result.status, issues: result.json.issues });
    expect(result.json.packageCount === 1, "expected one archived package", result.json);
    expect(result.json.goNativeWorkspace.buildTsPresent === false, "expected build:ts to be absent", result.json.goNativeWorkspace);
  });

  record("foreign lockfile fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("foreign-lockfile", (files) => ({
      ...files,
      extraFiles: { "package-lock.json": "{}\n" }
    })));
    expect(result.status !== 0, "expected foreign lockfile failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("foreign_lockfile_present"), "expected foreign_lockfile_present", result.json.issues);
  });

  record("package manager mismatch fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("bad-package-manager", (files) => {
      files.rootPackage.packageManager = "npm@10.0.0";
      return files;
    }));
    expect(result.status !== 0, "expected package manager mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_manager_mismatch"), "expected package_manager_mismatch", result.json.issues);
  });

  record("node engine mismatch fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("bad-node-engine", (files) => {
      files.rootPackage.engines.node = ">=20";
      return files;
    }));
    expect(result.status !== 0, "expected node engine mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("node_engine_mismatch"), "expected node_engine_mismatch", result.json.issues);
  });

  record("root helper dependency mismatch fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("bad-root-helper-dependency", (files) => {
      files.rootPackage.devDependencies["@modelcontextprotocol/sdk"] = "1.28.0";
      return files;
    }));
    expect(result.status !== 0, "expected root dependency version mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("root_dependency_spec_mismatch"), "expected root_dependency_spec_mismatch", result.json.issues);
  });

  record("root type mismatch fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("bad-root-type", (files) => {
      files.rootPackage.type = "commonjs";
      return files;
    }));
    expect(result.status !== 0, "expected root package type mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("root_package_type_mismatch"), "expected root_package_type_mismatch", result.json.issues);
  });

  record("root TypeScript dependency fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("root-typescript-dependency", (files) => {
      files.rootPackage.devDependencies.typescript = "5.8.3";
      return files;
    }));
    expect(result.status !== 0, "expected root TypeScript dependency failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("typescript_toolchain_dependency_present"), "expected typescript_toolchain_dependency_present", result.json.issues);
  });

  record("root build:ts script fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("root-build-ts", (files) => {
      files.rootPackage.scripts["build:ts"] = "node scripts/legacy-build.mjs";
      return files;
    }));
    expect(result.status !== 0, "expected root build:ts failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("typescript_build_script_present"), "expected typescript_build_script_present", result.json.issues);
  });

  record("root tsconfig fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("root-tsconfig", (files) => ({
      ...files,
      extraFiles: { "tsconfig.base.json": "{}\n" }
    })));
    expect(result.status !== 0, "expected root tsconfig failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("typescript_config_present"), "expected typescript_config_present", result.json.issues);
  });

  record("workspace package version mismatch fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("bad-package-version", (files) => {
      files.packageManifest.version = "0.2.0";
      return files;
    }));
    expect(result.status !== 0, "expected workspace package version mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("workspace_package_version_mismatch"), "expected workspace_package_version_mismatch", result.json.issues);
  });

  record("workspace package scripts fail", () => {
    const result = runWorkspaceCheck(setupWorkspace("package-script", (files) => {
      files.packageManifest.scripts = { build: "node scripts/package-build.mjs" };
      return files;
    }));
    expect(result.status !== 0, "expected package script failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("workspace_package_script_present"), "expected workspace_package_script_present", result.json.issues);
  });

  record("workspace package dependency fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("package-dependency", (files) => {
      files.packageManifest.dependencies = { zod: "4.0.0" };
      return files;
    }));
    expect(result.status !== 0, "expected package dependency failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("workspace_package_dependency_present"), "expected workspace_package_dependency_present", result.json.issues);
  });

  record("workspace package TypeScript toolchain dependency fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("package-typescript-dependency", (files) => {
      files.packageManifest.devDependencies = { "@types/node": "24.0.4" };
      return files;
    }));
    expect(result.status !== 0, "expected package TypeScript dependency failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("typescript_toolchain_dependency_present"), "expected typescript_toolchain_dependency_present", result.json.issues);
  });

  record("workspace package tsconfig fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("package-tsconfig", (files) => ({
      ...files,
      extraFiles: { "packages/core/tsconfig.json": "{}\n" }
    })));
    expect(result.status !== 0, "expected package tsconfig failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("workspace_package_tsconfig_present"), "expected workspace_package_tsconfig_present", result.json.issues);
  });

  record("workspace package test dir fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("package-test-dir", (files) => ({
      ...files,
      extraFiles: { "packages/core/test/catalog.test.ts": "test\n" }
    })));
    expect(result.status !== 0, "expected package test dir failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("workspace_package_test_dir_present"), "expected workspace_package_test_dir_present", result.json.issues);
  });

  record("workspace package dist dir fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("package-dist-dir", (files) => ({
      ...files,
      extraFiles: { "packages/core/dist/index.js": "export {};\n" }
    })));
    expect(result.status !== 0, "expected package dist dir failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("workspace_package_dist_present"), "expected workspace_package_dist_present", result.json.issues);
  });

  record("workspace package source dir fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("package-source-dir", (files) => ({
      ...files,
      extraFiles: { "packages/core/src/index.ts": "export {};\n" }
    })));
    expect(result.status !== 0, "expected package source dir failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("workspace_package_source_dir_present"), "expected workspace_package_source_dir_present", result.json.issues);
  });

  record("root Go build wrapper mismatch fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("bad-go-build-script", (files) => {
      files.rootPackage.scripts.build = "node scripts/build.mjs";
      return files;
    }));
    expect(result.status !== 0, "expected root Go build wrapper mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("go_build_script_mismatch"), "expected go_build_script_mismatch", result.json.issues);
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
