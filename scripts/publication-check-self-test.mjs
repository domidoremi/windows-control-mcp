import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { assertContractOutputShape } from "./contract-output-shape.mjs";

const root = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const publicationCheckPath = join(root, "scripts", "publication-check.mjs");
const tempDir = mkdtempSync(join(tmpdir(), "wcm-publication-check-"));
const tests = [];

function run(command, args, cwd, allowFailure = false) {
  const result = spawnSync(command, args, {
    cwd,
    encoding: "utf8",
    windowsHide: true
  });
  if (result.error) {
    throw result.error;
  }
  if (!allowFailure && result.status !== 0) {
    throw new Error(`${command} ${args.join(" ")} failed: ${result.stderr || result.stdout}`);
  }
  return result;
}

function runPublicationCheck(repoPath) {
  const result = run(process.execPath, [publicationCheckPath, "--root", repoPath], root, true);
  const stdout = String(result.stdout ?? "").trim();
  let json = null;
  try {
    json = JSON.parse(stdout);
  } catch (error) {
    throw new Error(`publication_check_output_not_json: ${error instanceof Error ? error.message : String(error)}; stdout=${stdout}`);
  }
  const output = {
    status: result.status ?? 1,
    stderr: result.stderr ?? "",
    json
  };
  assertContractOutputShape(output, expect);
  return output;
}

function writeFile(path, text = "") {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, text, "utf8");
}

function writeJson(path, value) {
  writeFile(path, `${JSON.stringify(value, null, 2)}\n`);
}

function setupRepo(name, options = {}) {
  const repoPath = join(tempDir, name);
  mkdirSync(repoPath, { recursive: true });
  run("git", ["init", "-q"], repoPath);
  run("git", ["config", "core.autocrlf", "false"], repoPath);
  writeFile(join(repoPath, ".gitignore"), [
    "/.env",
    "/.env.local",
    "/.codex/",
    "/AGENTS.md",
    "/WINDOWS_CONTROL_MCP_FUNCTION_SPEC.md",
    "/docs/evidence/client-config-backups/claude_desktop_config.example.json",
    "/docs/evidence/RECOVERY_EVIDENCE.md",
    ""
  ].join("\n"));
  writeFile(join(repoPath, "README.md"), "# readme\n");
  writeFile(join(repoPath, "README.zh-CN.md"), "# readme\n");
  writeFile(join(repoPath, "README.ja.md"), "# readme\n");
  const rootPackage = {
    name: "fixture",
    private: true,
    engines: {
      node: ">=22 <25"
    },
    repository: {
      type: "git",
      url: "https://github.com/domidoremi/windows-control-mcp.git"
    }
  };
  if (options.rootPackageNotPrivate) {
    rootPackage.private = false;
  }
  if (options.rootPackageNodeEngineMismatch) {
    rootPackage.engines.node = ">=20";
  }
  if (options.rootPackageRepositoryMissing) {
    delete rootPackage.repository;
  }
  writeJson(join(repoPath, "package.json"), rootPackage);
  for (const packageName of ["agent", "core", "maa-provider", "mcp"]) {
    writeFile(join(repoPath, "packages", packageName, "src", "index.ts"), "export {};\n");
    if (packageName === "agent") {
      writeFile(join(repoPath, "packages", packageName, "src", "cli.ts"), "export {};\n");
    }
    if (packageName === "mcp") {
      writeFile(join(repoPath, "packages", packageName, "src", "server.ts"), "export {};\n");
    }
    const manifest = {
      name: `@windows-control-mcp/${packageName}`,
      version: "0.1.0",
      private: packageName === "agent" || packageName === "mcp",
      type: "module",
      files: ["dist/"],
      engines: {
        node: ">=22 <25"
      },
      repository: {
        type: "git",
        url: "https://github.com/domidoremi/windows-control-mcp.git",
        directory: `packages/${packageName}`
      },
      main: "./dist/src/index.js",
      types: "./dist/src/index.d.ts",
      exports: {
        ".": {
          types: "./dist/src/index.d.ts",
          import: "./dist/src/index.js"
        }
      }
    };
    if (packageName === "agent") {
      delete manifest.main;
      delete manifest.types;
      delete manifest.exports;
    }
    if (packageName === "mcp") {
      delete manifest.main;
      delete manifest.types;
      delete manifest.exports;
    }
    if (options.missingPackagePrivate && packageName === "core") {
      delete manifest.private;
    }
    if (options.missingPackageType && packageName === "core") {
      delete manifest.type;
    }
    if (options.missingPackageFiles && packageName === "core") {
      delete manifest.files;
    }
    if (options.missingPackageEngine && packageName === "core") {
      delete manifest.engines;
    }
    if (options.packageEngineMismatch && packageName === "core") {
      manifest.engines.node = ">=20";
    }
    if (options.missingPackageRepository && packageName === "core") {
      delete manifest.repository;
    }
    if (options.packageRepositoryMismatch && packageName === "core") {
      manifest.repository.directory = "packages/wrong";
    }
    if (options.packagePublishConfigUnknownKey && packageName === "core") {
      manifest.publishConfig = { directory: "dist" };
    }
    if (options.packagePublishConfigRegistryMismatch && packageName === "core") {
      manifest.publishConfig = { registry: "https://example.com/" };
    }
    if (options.packageLicenseWithoutRootSource && packageName === "core") {
      manifest.license = "MIT";
    }
    if (options.privatePackageHasPublicEntrypoint && packageName === "agent") {
      manifest.main = "./dist/src/index.js";
      manifest.types = "./dist/src/index.d.ts";
      manifest.bin = {
        "windows-control-agent": "./dist/src/cli.js"
      };
    }
    if (options.privatePackageNotPrivate && packageName === "mcp") {
      manifest.private = false;
    }
    if (options.packageBinString && packageName === "core") {
      manifest.bin = "./dist/src/index.js";
    }
    if (options.packageBinNameMismatch && packageName === "core") {
      manifest.bin = {
        "windows-control-core-dev": "./dist/src/index.js"
      };
    }
    if (options.packageBinPathMismatch && packageName === "core") {
      manifest.bin = {
        "windows-control-core": "./dist/src/wrong.js"
      };
    }
    if (options.unexpectedPackageBin && packageName === "core") {
      manifest.bin = {
        "windows-control-core": "./dist/src/index.js"
      };
    }
    if (options.missingPackageBin && packageName === "core") {
      delete manifest.bin;
    }
    if (options.missingPackageTypes && packageName === "core") {
      delete manifest.types;
    }
    if (options.packageTypesMismatch && packageName === "core") {
      manifest.types = "./dist/src/wrong.d.ts";
    }
    if (options.packageExportsMainMismatch && packageName === "core") {
      manifest.exports["."].import = "./dist/src/other.js";
    }
    if (options.packageExportsTypesMismatch && packageName === "core") {
      manifest.exports["."].types = "./dist/src/other.d.ts";
    }
    if (options.forbiddenPackageFiles && packageName === "core") {
      manifest.files = ["dist/", "src/"];
    }
    if (options.forbiddenPackageSubpaths && packageName === "core") {
      manifest.files = ["dist/", "docs/evidence/", ".codex/agents/"];
    }
    if (options.parentTraversalPackageFiles && packageName === "core") {
      manifest.files = ["dist/", "dist/../src/"];
    }
    if (options.outsidePackageFiles && packageName === "core") {
      manifest.files = ["dist/", "../outside/"];
    }
    if (options.entrypointOutsideFiles && packageName === "core") {
      manifest.main = "./lib/index.js";
    }
    if (options.entrypointParentTraversal && packageName === "core") {
      manifest.main = "./dist/../src/index.js";
    }
    if (options.missingEntrypointSource && packageName === "core") {
      manifest.main = "./dist/src/missing.js";
    }
    writeJson(join(repoPath, "packages", packageName, "package.json"), manifest);
  }
  if (options.extraPackageMissingFiles) {
    writeJson(join(repoPath, "packages", "extra", "package.json"), {
      name: "@windows-control-mcp/extra",
      version: "0.1.0",
      private: false,
      main: "./dist/src/index.js"
    });
  }
  if (options.unexpectedDoc) {
    writeFile(join(repoPath, "docs", "public.md"), "# internal\n");
  }
  if (options.unignoredInternalPath) {
    writeFile(join(repoPath, ".gitignore"), [
      "/.env",
      "/.env.local",
      "/.codex/",
      "/AGENTS.md",
      "/WINDOWS_CONTROL_MCP_FUNCTION_SPEC.md",
      "/docs/evidence/client-config-backups/claude_desktop_config.example.json",
      ""
    ].join("\n"));
  }
  if (options.unignoredCodexPath) {
    writeFile(join(repoPath, ".gitignore"), [
      "/.env",
      "/.env.local",
      "/AGENTS.md",
      "/WINDOWS_CONTROL_MCP_FUNCTION_SPEC.md",
      "/docs/evidence/client-config-backups/claude_desktop_config.example.json",
      "/docs/evidence/RECOVERY_EVIDENCE.md",
      ""
    ].join("\n"));
  }
  if (options.trackedInternalPath) {
    writeFile(join(repoPath, ".env"), "SECRET=local-only\n");
  }
  const filesToAdd = [
    ".gitignore",
    "README.md",
    "README.zh-CN.md",
    "README.ja.md",
    "package.json",
    "packages/agent/package.json",
    "packages/core/package.json",
    "packages/maa-provider/package.json",
    "packages/mcp/package.json"
  ];
  if (options.unexpectedDoc) {
    filesToAdd.push("docs/public.md");
  }
  run("git", ["add", "--", ...filesToAdd], repoPath);
  if (options.trackedInternalPath) {
    run("git", ["add", "--force", "--", ".env"], repoPath);
  }
  return repoPath;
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

function record(name, runTest) {
  try {
    runTest();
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
  record("allowed localized README docs pass", () => {
    const result = runPublicationCheck(setupRepo("valid"));
    expect(result.status === 0, "expected valid repo status 0", { status: result.status, issues: result.json.issues });
    expect(result.json.trackedDocs.length === 3, "expected three tracked README docs", result.json.trackedDocs);
    expect(result.json.ignoredPaths.length === 8, "expected eight ignored internal paths", result.json.ignoredPaths);
    expect(result.json.trackedInternalPaths.length === 0, "expected no tracked internal paths", result.json.trackedInternalPaths);
    expect(result.json.packageManifestBoundary.length === 4, "expected four workspace package manifests", result.json.packageManifestBoundary);
    expect(
      result.json.packageManifestBoundary.some((entry) => entry.path === "packages/agent/package.json" && entry.private === true && entry.mainEntrypoint === null && entry.typesEntrypoint === null),
      "expected agent private-package evidence",
      result.json.packageManifestBoundary
    );
    expect(
      result.json.packageManifestBoundary.some((entry) => entry.path === "packages/mcp/package.json" && entry.private === true && entry.mainEntrypoint === null && entry.typesEntrypoint === null),
      "expected mcp private-package evidence",
      result.json.packageManifestBoundary
    );
  });

  record("unexpected tracked docs fail", () => {
    const result = runPublicationCheck(setupRepo("unexpected-doc", { unexpectedDoc: true }));
    expect(result.status !== 0, "expected unexpected docs to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("tracked_docs_mismatch"), "expected tracked_docs_mismatch", result.json.issues);
    expect(result.json.issues[0]?.unexpected?.includes("docs/public.md"), "expected docs/public.md in unexpected docs", result.json.issues);
  });

  record("unignored internal path fails", () => {
    const result = runPublicationCheck(setupRepo("unignored-internal", { unignoredInternalPath: true }));
    expect(result.status !== 0, "expected unignored internal path to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("internal_paths_not_ignored"), "expected internal_paths_not_ignored", result.json.issues);
    expect(
      result.json.issues[0]?.paths?.includes("docs/evidence/RECOVERY_EVIDENCE.md"),
      "expected RECOVERY_EVIDENCE path in issue",
      result.json.issues
    );
  });

  record("unignored codex context path fails", () => {
    const result = runPublicationCheck(setupRepo("unignored-codex", { unignoredCodexPath: true }));
    expect(result.status !== 0, "expected unignored codex path to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("internal_paths_not_ignored"), "expected internal_paths_not_ignored", result.json.issues);
    expect(
      result.json.issues.some((issue) => Array.isArray(issue.paths) && issue.paths.includes(".codex/config.toml")),
      "expected .codex/config.toml in unignored internal issue",
      result.json.issues
    );
  });

  record("tracked internal path fails even when ignored", () => {
    const result = runPublicationCheck(setupRepo("tracked-internal", { trackedInternalPath: true }));
    expect(result.status !== 0, "expected tracked internal path to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("internal_paths_tracked"), "expected internal_paths_tracked", result.json.issues);
    expect(
      result.json.issues.some((issue) => Array.isArray(issue.paths) && issue.paths.includes(".env")),
      "expected .env in tracked internal issue",
      result.json.issues
    );
  });

  record("root package must stay private", () => {
    const result = runPublicationCheck(setupRepo("root-not-private", { rootPackageNotPrivate: true }));
    expect(result.status !== 0, "expected root package boundary failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("root_package_not_private"), "expected root_package_not_private", result.json.issues);
  });

  record("root package must declare publication metadata source", () => {
    const result = runPublicationCheck(setupRepo("root-repository-missing", { rootPackageRepositoryMissing: true }));
    expect(result.status !== 0, "expected root repository boundary failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("root_package_repository_invalid"), "expected root_package_repository_invalid", result.json.issues);
  });

  record("root package node engine must match publication policy", () => {
    const result = runPublicationCheck(setupRepo("root-engine-mismatch", { rootPackageNodeEngineMismatch: true }));
    expect(result.status !== 0, "expected root node engine boundary failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("root_package_node_engine_mismatch"), "expected root_package_node_engine_mismatch", result.json.issues);
  });

  record("workspace package private flag is required", () => {
    const result = runPublicationCheck(setupRepo("missing-package-private", { missingPackagePrivate: true }));
    expect(result.status !== 0, "expected package private flag failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_private_flag_missing"), "expected package_private_flag_missing", result.json.issues);
  });

  record("publishable workspace package type module is required", () => {
    const result = runPublicationCheck(setupRepo("missing-package-type", { missingPackageType: true }));
    expect(result.status !== 0, "expected package type module failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_type_module_required"), "expected package_type_module_required", result.json.issues);
  });

  record("publishable workspace package node engine is required", () => {
    const result = runPublicationCheck(setupRepo("missing-package-engine", { missingPackageEngine: true }));
    expect(result.status !== 0, "expected package node engine boundary failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_node_engine_mismatch"), "expected package_node_engine_mismatch", result.json.issues);
  });

  record("publishable workspace package node engine must match root", () => {
    const result = runPublicationCheck(setupRepo("package-engine-mismatch", { packageEngineMismatch: true }));
    expect(result.status !== 0, "expected package node engine mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_node_engine_mismatch"), "expected package_node_engine_mismatch", result.json.issues);
  });

  record("publishable workspace package repository is required", () => {
    const result = runPublicationCheck(setupRepo("missing-package-repository", { missingPackageRepository: true }));
    expect(result.status !== 0, "expected package repository boundary failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_repository_mismatch"), "expected package_repository_mismatch", result.json.issues);
  });

  record("publishable workspace package repository directory must match package", () => {
    const result = runPublicationCheck(setupRepo("package-repository-mismatch", { packageRepositoryMismatch: true }));
    expect(result.status !== 0, "expected package repository mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_repository_mismatch"), "expected package_repository_mismatch", result.json.issues);
  });

  record("publishable workspace package publishConfig rejects content overrides", () => {
    const result = runPublicationCheck(setupRepo("publish-config-unknown-key", { packagePublishConfigUnknownKey: true }));
    expect(result.status !== 0, "expected publishConfig unknown key failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_publish_config_unknown_key"), "expected package_publish_config_unknown_key", result.json.issues);
  });

  record("publishable workspace package publishConfig rejects non-npm registry", () => {
    const result = runPublicationCheck(setupRepo("publish-config-registry-mismatch", { packagePublishConfigRegistryMismatch: true }));
    expect(result.status !== 0, "expected publishConfig registry failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_publish_config_registry_invalid"), "expected package_publish_config_registry_invalid", result.json.issues);
  });

  record("publishable workspace package license needs root source", () => {
    const result = runPublicationCheck(setupRepo("package-license-without-root-source", { packageLicenseWithoutRootSource: true }));
    expect(result.status !== 0, "expected package license source failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_license_without_root_source"), "expected package_license_without_root_source", result.json.issues);
  });

  record("publishable workspace package bin string form is rejected", () => {
    const result = runPublicationCheck(setupRepo("package-bin-string", { packageBinString: true }));
    expect(result.status !== 0, "expected package bin string failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_bin_manifest_mismatch"), "expected package_bin_manifest_mismatch", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.actualShape === "string" && issue.path === "packages/core/package.json"),
      "expected string bin shape evidence",
      result.json.issues
    );
  });

  record("publishable workspace package bin command name must match policy", () => {
    const result = runPublicationCheck(setupRepo("package-bin-name-mismatch", { packageBinNameMismatch: true }));
    expect(result.status !== 0, "expected package bin name failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_bin_manifest_mismatch"), "expected package_bin_manifest_mismatch", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.path === "packages/core/package.json" && issue.expected?.length === 0 && issue.actual?.some((bin) => bin.name === "windows-control-core-dev")),
      "expected core bin policy evidence",
      result.json.issues
    );
  });

  record("publishable workspace package bin path must match policy", () => {
    const result = runPublicationCheck(setupRepo("package-bin-path-mismatch", { packageBinPathMismatch: true }));
    expect(result.status !== 0, "expected package bin path failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_bin_manifest_mismatch"), "expected package_bin_manifest_mismatch", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.path === "packages/core/package.json" && issue.actual?.some((bin) => bin.path === "dist/src/wrong.js")),
      "expected core bin path policy evidence",
      result.json.issues
    );
  });

  record("publishable workspace package rejects unexpected bin commands", () => {
    const result = runPublicationCheck(setupRepo("unexpected-package-bin", { unexpectedPackageBin: true }));
    expect(result.status !== 0, "expected unexpected package bin failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_bin_manifest_mismatch"), "expected package_bin_manifest_mismatch", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.path === "packages/core/package.json" && issue.actual?.some((bin) => bin.name === "windows-control-core")),
      "expected unexpected core bin evidence",
      result.json.issues
    );
  });

  record("publishable workspace package types entrypoint is required", () => {
    const result = runPublicationCheck(setupRepo("missing-package-types", { missingPackageTypes: true }));
    expect(result.status !== 0, "expected package types entrypoint failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_types_entrypoint_mismatch"), "expected package_types_entrypoint_mismatch", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.expected === "dist/src/index.d.ts" && issue.actual === null),
      "expected missing package types evidence",
      result.json.issues
    );
  });

  record("publishable workspace package types entrypoint must match main", () => {
    const result = runPublicationCheck(setupRepo("package-types-mismatch", { packageTypesMismatch: true }));
    expect(result.status !== 0, "expected package types mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_types_entrypoint_mismatch"), "expected package_types_entrypoint_mismatch", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.expected === "dist/src/index.d.ts" && issue.actual === "dist/src/wrong.d.ts"),
      "expected mismatched package types evidence",
      result.json.issues
    );
  });

  record("publishable workspace package root export import must match main", () => {
    const result = runPublicationCheck(setupRepo("package-exports-main-mismatch", { packageExportsMainMismatch: true }));
    expect(result.status !== 0, "expected package exports main mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_exports_main_mismatch"), "expected package_exports_main_mismatch", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.expected === "dist/src/index.js" && issue.actual === "dist/src/other.js"),
      "expected mismatched root export import evidence",
      result.json.issues
    );
  });

  record("publishable workspace package root export types must match package types", () => {
    const result = runPublicationCheck(setupRepo("package-exports-types-mismatch", { packageExportsTypesMismatch: true }));
    expect(result.status !== 0, "expected package exports types mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_exports_types_mismatch"), "expected package_exports_types_mismatch", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.expected === "dist/src/index.d.ts" && issue.actual === "dist/src/other.d.ts"),
      "expected mismatched root export types evidence",
      result.json.issues
    );
  });

  record("publishable workspace package files allowlist is required", () => {
    const result = runPublicationCheck(setupRepo("missing-package-files", { missingPackageFiles: true }));
    expect(result.status !== 0, "expected package files allowlist failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_files_allowlist_missing"), "expected package_files_allowlist_missing", result.json.issues);
    expect(issueCodes(result).includes("package_files_dist_missing"), "expected package_files_dist_missing", result.json.issues);
  });

  record("workspace package files allowlist rejects source entries", () => {
    const result = runPublicationCheck(setupRepo("forbidden-package-files", { forbiddenPackageFiles: true }));
    expect(result.status !== 0, "expected forbidden package files failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_files_forbidden_entry"), "expected package_files_forbidden_entry", result.json.issues);
    expect(
      result.json.issues.some((issue) => Array.isArray(issue.entries) && issue.entries.includes("src/")),
      "expected src/ in forbidden files entries",
      result.json.issues
    );
  });

  record("workspace package files allowlist rejects internal subpaths", () => {
    const result = runPublicationCheck(setupRepo("forbidden-package-subpaths", { forbiddenPackageSubpaths: true }));
    expect(result.status !== 0, "expected forbidden package subpaths failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_files_forbidden_entry"), "expected package_files_forbidden_entry", result.json.issues);
    expect(
      result.json.issues.some((issue) => Array.isArray(issue.entries) && issue.entries.includes("docs/evidence/") && issue.entries.includes(".codex/agents/")),
      "expected internal subpaths in forbidden files entries",
      result.json.issues
    );
  });

  record("workspace package files allowlist rejects parent traversal entries", () => {
    const result = runPublicationCheck(setupRepo("parent-traversal-package-files", { parentTraversalPackageFiles: true }));
    expect(result.status !== 0, "expected parent traversal package files failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_files_forbidden_entry"), "expected package_files_forbidden_entry", result.json.issues);
    expect(
      result.json.issues.some((issue) => Array.isArray(issue.entries) && issue.entries.includes("dist/../src/")),
      "expected dist/../src/ in forbidden files entries",
      result.json.issues
    );
  });

  record("workspace package files allowlist rejects outside-root entries", () => {
    const result = runPublicationCheck(setupRepo("outside-package-files", { outsidePackageFiles: true }));
    expect(result.status !== 0, "expected outside package files failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_files_forbidden_entry"), "expected package_files_forbidden_entry", result.json.issues);
    expect(
      result.json.issues.some((issue) => Array.isArray(issue.entries) && issue.entries.includes("../outside/")),
      "expected outside path in forbidden files entries",
      result.json.issues
    );
  });

  record("workspace package entrypoints reject parent traversal paths", () => {
    const result = runPublicationCheck(setupRepo("entrypoint-parent-traversal", { entrypointParentTraversal: true }));
    expect(result.status !== 0, "expected entrypoint parent traversal failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_entrypoint_forbidden_path"), "expected package_entrypoint_forbidden_path", result.json.issues);
    expect(
      result.json.issues.some((issue) => Array.isArray(issue.entrypoints) && issue.entrypoints.some((entrypoint) => entrypoint.path === "dist/../src/index.js")),
      "expected dist/../src/index.js in forbidden entrypoints",
      result.json.issues
    );
  });

  record("workspace package entrypoints must be covered by files allowlist", () => {
    const result = runPublicationCheck(setupRepo("entrypoint-outside-files", { entrypointOutsideFiles: true }));
    expect(result.status !== 0, "expected package entrypoint allowlist failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_entrypoint_not_allowlisted"), "expected package_entrypoint_not_allowlisted", result.json.issues);
    expect(
      result.json.issues.some((issue) => Array.isArray(issue.entrypoints) && issue.entrypoints.some((entrypoint) => entrypoint.path === "lib/index.js")),
      "expected lib/index.js in uncovered entrypoints",
      result.json.issues
    );
  });

  record("workspace package dist entrypoints must map to source files", () => {
    const result = runPublicationCheck(setupRepo("missing-entrypoint-source", { missingEntrypointSource: true }));
    expect(result.status !== 0, "expected package entrypoint source failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_entrypoint_source_missing"), "expected package_entrypoint_source_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => Array.isArray(issue.entrypoints) && issue.entrypoints.some((entrypoint) => entrypoint.sourcePath === "packages/core/src/missing.ts")),
      "expected packages/core/src/missing.ts in missing entrypoint sources",
      result.json.issues
    );
  });

  record("private compatibility package must not publish entrypoints", () => {
    const result = runPublicationCheck(setupRepo("private-package-entrypoint", { privatePackageHasPublicEntrypoint: true }));
    expect(result.status !== 0, "expected private package entrypoint failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("private_package_public_entrypoint_present"), "expected private_package_public_entrypoint_present", result.json.issues);
  });

  record("private compatibility package must remain private", () => {
    const result = runPublicationCheck(setupRepo("private-package-not-private", { privatePackageNotPrivate: true }));
    expect(result.status !== 0, "expected private package private-flag failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_private_flag_must_be_true"), "expected package_private_flag_must_be_true", result.json.issues);
  });

  record("new workspace packages are checked dynamically", () => {
    const result = runPublicationCheck(setupRepo("extra-package-missing-files", { extraPackageMissingFiles: true }));
    expect(result.status !== 0, "expected extra workspace package boundary failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_files_allowlist_missing"), "expected package_files_allowlist_missing", result.json.issues);
    expect(
      result.json.packageManifestBoundary.some((entry) => entry.path === "packages/extra/package.json"),
      "expected extra package manifest in boundary summary",
      result.json.packageManifestBoundary
    );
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
