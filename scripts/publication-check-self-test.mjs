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
    const manifest = {
      name: `@windows-control-mcp/${packageName}`,
      version: "0.1.0",
      private: true,
      type: "module",
      engines: {
        node: ">=22 <25"
      },
      repository: {
        type: "git",
        url: "https://github.com/domidoremi/windows-control-mcp.git",
        directory: `packages/${packageName}`
      }
    };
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
    if (options.privatePackageHasPublicEntrypoint && packageName === "core") {
      manifest.main = "./dist/src/index.js";
      manifest.types = "./dist/src/index.d.ts";
      manifest.exports = {
        ".": {
          types: "./dist/src/index.d.ts",
          import: "./dist/src/index.js"
        }
      };
      manifest.bin = {
        "windows-control-core": "./dist/src/index.js"
      };
      manifest.publishConfig = { access: "public" };
    }
    if (options.privatePackageNotPrivate && packageName === "mcp") {
      manifest.private = false;
    }
    if (options.archivedPackageForbiddenMetadata && packageName === "core") {
      manifest.files = ["dist/"];
      manifest.scripts = { build: "node scripts/build.mjs" };
      manifest.dependencies = { zod: "4.0.0" };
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
      result.json.packageManifestBoundary.every((entry) => entry.private === true && entry.mainEntrypoint === null && entry.typesEntrypoint === null && entry.rootExportEntrypoints === null),
      "expected every workspace package to remain private without public entrypoints",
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

  record("workspace package must remain private", () => {
    const result = runPublicationCheck(setupRepo("private-package-not-private", { privatePackageNotPrivate: true }));
    expect(result.status !== 0, "expected private package private-flag failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_private_flag_must_be_true"), "expected package_private_flag_must_be_true", result.json.issues);
  });

  record("archived package must not publish entrypoints", () => {
    const result = runPublicationCheck(setupRepo("private-package-entrypoint", { privatePackageHasPublicEntrypoint: true }));
    expect(result.status !== 0, "expected private package entrypoint failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("private_package_public_entrypoint_present"), "expected private_package_public_entrypoint_present", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.path === "packages/core/package.json" && issue.fields?.includes("exports") && issue.fields?.includes("publishConfig")),
      "expected private package public-surface field evidence",
      result.json.issues
    );
  });

  record("archived package must not expose files scripts or dependencies", () => {
    const result = runPublicationCheck(setupRepo("archived-package-forbidden-metadata", { archivedPackageForbiddenMetadata: true }));
    expect(result.status !== 0, "expected archived package metadata failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("private_package_public_entrypoint_present"), "expected private_package_public_entrypoint_present", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.path === "packages/core/package.json" && issue.fields?.includes("files") && issue.fields?.includes("scripts") && issue.fields?.includes("dependencies")),
      "expected archived package forbidden metadata field evidence",
      result.json.issues
    );
  });

  record("new workspace packages are checked dynamically", () => {
    const result = runPublicationCheck(setupRepo("extra-package-missing-files", { extraPackageMissingFiles: true }));
    expect(result.status !== 0, "expected extra workspace package boundary failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("package_private_flag_must_be_true"), "expected package_private_flag_must_be_true", result.json.issues);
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
