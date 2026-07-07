import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { spawnSync } from "node:child_process";
import { assertContractOutputShape } from "./contract-output-shape.mjs";

const root = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const workspaceCheckPath = join(root, "scripts", "workspace-check.mjs");
const tempDir = mkdtempSync(join(tmpdir(), "wcm-workspace-check-"));
const tests = [];

function writeJson(path, value) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, JSON.stringify(value, null, 2), "utf8");
}

function writeText(path, text) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, text, "utf8");
}

function setupWorkspace(name, mutate = () => {}) {
  const repoPath = join(tempDir, name);
  mkdirSync(repoPath, { recursive: true });
  const rootPackage = {
    name: "windows-control-mcp-workspace",
    version: "0.1.0",
    private: true,
    type: "module",
    packageManager: "pnpm@10.12.1",
    engines: {
      node: ">=22 <25"
    },
    devDependencies: {
      "@modelcontextprotocol/sdk": "1.29.0",
      "@types/node": "24.0.4",
      typescript: "5.8.3"
    },
    scripts: {
      build: "scripts\\go-build-native.cmd",
      "build:ts": "corepack pnpm -r --workspace-concurrency=1 --filter ./packages/* build"
    }
  };
  const packageManifest = {
    name: "@windows-control-mcp/core",
    version: "0.1.0",
    type: "module",
    scripts: {
      build: "tsc -p tsconfig.json"
    },
    dependencies: {
      zod: "4.0.0"
    },
    devDependencies: {
      "@types/node": "24.0.4",
      typescript: "5.8.3"
    }
  };
  const packageTsconfig = {
    extends: "../../tsconfig.base.json",
    compilerOptions: {
      rootDir: ".",
      outDir: "dist"
    },
    include: ["src/**/*.ts", "test/**/*.ts"]
  };
  const baseTsconfig = {
    compilerOptions: {
      target: "ES2022",
      module: "NodeNext",
      moduleResolution: "NodeNext",
      strict: true,
      declaration: true,
      sourceMap: true,
      esModuleInterop: true,
      forceConsistentCasingInFileNames: true,
      skipLibCheck: true,
      resolveJsonModule: true,
      types: ["node"]
    }
  };
  const files = {
    rootPackage,
    packageManifest,
    baseTsconfig,
    packageTsconfig,
    workspaceText: "packages:\n  - \"packages/*\"\n",
    lockfileText: "lockfileVersion: '9.0'\n",
    extraFiles: [],
    packageDirs: ["packages/core/src", "packages/core/test"]
  };
  mutate(files);
  writeJson(join(repoPath, "package.json"), files.rootPackage);
  if (files.baseTsconfig !== null) {
    writeJson(join(repoPath, "tsconfig.base.json"), files.baseTsconfig);
  }
  writeJson(join(repoPath, "packages", "core", "package.json"), files.packageManifest);
  if (files.packageTsconfig !== null) {
    writeJson(join(repoPath, "packages", "core", "tsconfig.json"), files.packageTsconfig);
  }
  writeText(join(repoPath, "pnpm-workspace.yaml"), files.workspaceText);
  if (files.lockfileText !== null) {
    writeText(join(repoPath, "pnpm-lock.yaml"), files.lockfileText);
  }
  for (const packageDir of files.packageDirs) {
    writeText(join(repoPath, packageDir, ".keep"), "");
  }
  for (const extraFile of files.extraFiles) {
    writeText(join(repoPath, extraFile), "");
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
  record("valid pnpm workspace passes", () => {
    const result = runWorkspaceCheck(setupWorkspace("valid"));
    expect(result.status === 0, "expected valid workspace status 0", { status: result.status, issues: result.json.issues });
    expect(result.json.packageCount === 1, "expected one package", result.json);
  });

  record("foreign lockfile fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("foreign-lock", (files) => {
      files.extraFiles.push("package-lock.json");
    }));
    expect(result.status !== 0, "expected foreign lockfile failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("foreign_lockfile_present"), "expected foreign_lockfile_present", result.json.issues);
  });

  record("package manager mismatch fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("bad-package-manager", (files) => {
      files.rootPackage.packageManager = "npm@11.0.0";
    }));
    expect(result.status !== 0, "expected package manager mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_manager_mismatch"), "expected package_manager_mismatch", result.json.issues);
  });

  record("root node engine mismatch fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("bad-node-engine", (files) => {
      files.rootPackage.engines.node = ">=20";
    }));
    expect(result.status !== 0, "expected node engine mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("node_engine_mismatch"), "expected node_engine_mismatch", result.json.issues);
  });

  record("root dependency version mismatch fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("bad-root-dependency-version", (files) => {
      files.rootPackage.devDependencies.typescript = "5.7.0";
    }));
    expect(result.status !== 0, "expected root dependency version mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("root_dependency_spec_mismatch"), "expected root_dependency_spec_mismatch", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.code === "root_dependency_spec_mismatch" && issue.dependencyName === "typescript"),
      "expected typescript dependency mismatch evidence",
      result.json.issues
    );
  });

  record("root package type module mismatch fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("bad-root-package-type", (files) => {
      delete files.rootPackage.type;
    }));
    expect(result.status !== 0, "expected root package type mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("root_package_type_mismatch"), "expected root_package_type_mismatch", result.json.issues);
  });

  record("shared base tsconfig missing fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("missing-base-tsconfig", (files) => {
      files.baseTsconfig = null;
    }));
    expect(result.status !== 0, "expected shared base tsconfig missing failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("base_tsconfig_missing"), "expected base_tsconfig_missing", result.json.issues);
  });

  record("shared base tsconfig NodeNext mismatch fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("bad-base-tsconfig-module", (files) => {
      files.baseTsconfig.compilerOptions.module = "ESNext";
    }));
    expect(result.status !== 0, "expected shared base tsconfig module failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("base_tsconfig_compiler_option_mismatch"), "expected base_tsconfig_compiler_option_mismatch", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.code === "base_tsconfig_compiler_option_mismatch" && issue.option === "module"),
      "expected module option mismatch evidence",
      result.json.issues
    );
  });

  record("workspace package version mismatch fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("bad-package-version", (files) => {
      files.packageManifest.version = "0.2.0";
    }));
    expect(result.status !== 0, "expected workspace package version mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("workspace_package_version_mismatch"), "expected workspace_package_version_mismatch", result.json.issues);
  });

  record("workspace package dependency version mismatch fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("bad-package-dependency-version", (files) => {
      files.packageManifest.dependencies.zod = "^4.0.0";
    }));
    expect(result.status !== 0, "expected workspace package dependency version mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("workspace_dependency_spec_mismatch"), "expected workspace_dependency_spec_mismatch", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.code === "workspace_dependency_spec_mismatch" && issue.packageDir === "core" && issue.dependencyName === "zod"),
      "expected zod dependency mismatch evidence",
      result.json.issues
    );
  });

  record("workspace package toolchain dependency mismatch fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("bad-package-toolchain-dependency", (files) => {
      files.packageManifest.devDependencies["@types/node"] = "23.0.0";
    }));
    expect(result.status !== 0, "expected workspace package toolchain dependency mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("workspace_dependency_spec_mismatch"), "expected workspace_dependency_spec_mismatch", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.code === "workspace_dependency_spec_mismatch" && issue.dependencyName === "@types/node"),
      "expected @types/node dependency mismatch evidence",
      result.json.issues
    );
  });

  record("unknown internal workspace dependency fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("unknown-internal-dependency", (files) => {
      files.packageManifest.dependencies = {
        zod: "4.0.0",
        "@windows-control-mcp/missing": "workspace:*"
      };
    }));
    expect(result.status !== 0, "expected unknown internal dependency failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("workspace_internal_dependency_unknown"), "expected workspace_internal_dependency_unknown", result.json.issues);
  });

  record("internal workspace dependency spec mismatch fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("bad-internal-dependency-spec", (files) => {
      files.packageManifest.dependencies = {
        zod: "4.0.0",
        "@windows-control-mcp/core": "^0.1.0"
      };
    }));
    expect(result.status !== 0, "expected internal dependency spec mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("workspace_internal_dependency_spec_mismatch"), "expected workspace_internal_dependency_spec_mismatch", result.json.issues);
  });

  record("workspace build script mismatch fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("bad-build-script", (files) => {
      files.packageManifest.scripts.build = "tsc";
    }));
    expect(result.status !== 0, "expected build script mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("workspace_build_script_missing"), "expected workspace_build_script_missing", result.json.issues);
  });

  record("workspace package tsconfig missing fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("missing-tsconfig", (files) => {
      files.packageTsconfig = null;
    }));
    expect(result.status !== 0, "expected workspace package tsconfig missing failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("workspace_package_tsconfig_missing"), "expected workspace_package_tsconfig_missing", result.json.issues);
  });

  record("workspace package tsconfig output mismatch fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("bad-tsconfig-output", (files) => {
      files.packageTsconfig.compilerOptions.outDir = "lib";
    }));
    expect(result.status !== 0, "expected workspace package tsconfig output failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("workspace_package_tsconfig_out_dir_mismatch"), "expected workspace_package_tsconfig_out_dir_mismatch", result.json.issues);
  });

  record("workspace package tsconfig include mismatch fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("bad-tsconfig-include", (files) => {
      files.packageTsconfig.include = ["src/**/*.ts"];
    }));
    expect(result.status !== 0, "expected workspace package tsconfig include failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("workspace_package_tsconfig_include_mismatch"), "expected workspace_package_tsconfig_include_mismatch", result.json.issues);
  });

  record("workspace selector mismatch fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("bad-selector", (files) => {
      files.rootPackage.scripts["build:ts"] = "corepack pnpm -r --filter ./packages/** build";
    }));
    expect(result.status !== 0, "expected selector mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("typescript_build_selector_mismatch"), "expected typescript_build_selector_mismatch", result.json.issues);
  });

  record("root Go build wrapper mismatch fails", () => {
    const result = runWorkspaceCheck(setupWorkspace("bad-go-build", (files) => {
      files.rootPackage.scripts.build = "corepack pnpm -r build";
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
