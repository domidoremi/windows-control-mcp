import { spawnSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { isAbsolute, join, resolve } from "node:path";

const defaultRoot = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const argv = process.argv.slice(2);
const root = resolveInputPath(readOption("--root") ?? defaultRoot);
const expectedTrackedDocs = ["README.ja.md", "README.md", "README.zh-CN.md"];
const requiredIgnoredPaths = [
  ".env",
  ".env.local",
  ".codex/config.toml",
  ".codex/agents/project-architect.toml",
  "AGENTS.md",
  "WINDOWS_CONTROL_MCP_FUNCTION_SPEC.md",
  "docs/evidence/client-config-backups/claude_desktop_config.example.json",
  "docs/evidence/RECOVERY_EVIDENCE.md"
];
const rootPackageManifest = "package.json";
const requiredNodeEngine = ">=22 <25";
const allowedPublishConfigKeys = new Set(["access", "registry", "tag", "provenance"]);
const allowedPublishConfigAccess = new Set(["public", "restricted"]);
const allowedPublishConfigRegistries = new Set(["https://registry.npmjs.org", "https://registry.npmjs.org/"]);
const privateWorkspacePackagePaths = new Set([
  "packages/agent/package.json",
  "packages/mcp/package.json"
]);
const forbiddenPackageFileEntries = new Set([
  ".",
  "./",
  "*",
  "**",
  "src",
  "src/",
  "test",
  "test/",
  "tests",
  "tests/",
  "docs",
  "docs/",
  ".codex",
  ".codex/",
  "AGENTS.md",
  "WINDOWS_CONTROL_MCP_FUNCTION_SPEC.md"
]);
const forbiddenPackageFilePrefixes = [
  ".codex/",
  "docs/",
  "src/",
  "test/",
  "tests/"
];
const issues = [];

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

function runGit(args, options = {}) {
  const result = spawnSync("git", args, {
    cwd: root,
    encoding: "utf8",
    windowsHide: true
  });
  if (result.error) {
    throw result.error;
  }
  if (!options.allowFailure && result.status !== 0) {
    throw new Error(`git ${args.join(" ")} failed: ${result.stderr || result.stdout}`);
  }
  return result;
}

function lines(text) {
  return text.split(/\r?\n/).map((line) => line.trim()).filter(Boolean);
}

function addIssue(code, message, details = {}) {
  issues.push({ code, message, ...details });
}

function isPlainObject(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function readJsonFile(path) {
  try {
    return JSON.parse(readFileSync(path, "utf8").replace(/^\uFEFF/, ""));
  } catch (error) {
    addIssue("package_manifest_parse_failed", "Required package manifest could not be parsed.", {
      path,
      error: error instanceof Error ? error.message : String(error)
    });
    return null;
  }
}

function normalizePackagePath(path) {
  return String(path ?? "")
    .replace(/\\/g, "/")
    .replace(/^\.\//, "")
    .replace(/\/+$/, (match) => (match.length > 0 ? "/" : ""));
}

function hasParentTraversalSegment(path) {
  return normalizePackagePath(path).split("/").includes("..");
}

function addPackageEntrypoint(entries, source, value) {
  if (typeof value !== "string" || value.length === 0 || value.startsWith("#")) {
    return;
  }
  entries.push({ source, path: normalizePackagePath(value) });
}

function collectExportEntrypoints(entries, source, value) {
  if (typeof value === "string") {
    addPackageEntrypoint(entries, source, value);
    return;
  }
  if (Array.isArray(value)) {
    value.forEach((item, index) => collectExportEntrypoints(entries, `${source}[${index}]`, item));
    return;
  }
  if (value && typeof value === "object") {
    for (const [key, item] of Object.entries(value)) {
      collectExportEntrypoints(entries, `${source}.${key}`, item);
    }
  }
}

function collectPackageEntrypoints(manifest) {
  const entries = [];
  addPackageEntrypoint(entries, "main", manifest.main);
  addPackageEntrypoint(entries, "types", manifest.types);
  if (typeof manifest.bin === "string") {
    addPackageEntrypoint(entries, "bin", manifest.bin);
  } else if (manifest.bin && typeof manifest.bin === "object") {
    for (const [name, value] of Object.entries(manifest.bin)) {
      addPackageEntrypoint(entries, `bin.${name}`, value);
    }
  }
  collectExportEntrypoints(entries, "exports", manifest.exports);
  return entries;
}

function collectPackageBinEntries(manifest) {
  if (manifest.bin === undefined) {
    return {
      shape: "missing",
      validShape: true,
      entries: []
    };
  }
  if (typeof manifest.bin === "string") {
    return {
      shape: "string",
      validShape: false,
      entries: [{ name: null, path: normalizePackagePath(manifest.bin) }]
    };
  }
  if (!isPlainObject(manifest.bin)) {
    return {
      shape: Array.isArray(manifest.bin) ? "array" : typeof manifest.bin,
      validShape: false,
      entries: []
    };
  }
  const entries = Object.entries(manifest.bin).map(([name, value]) => ({
    name,
    path: typeof value === "string" ? normalizePackagePath(value) : null,
    valid: typeof value === "string"
  }));
  return {
    shape: "object",
    validShape: entries.every((entry) => entry.valid),
    entries
  };
}

function packageBinEntriesMatch(actualEntries, expectedEntries) {
  if (actualEntries.length !== expectedEntries.size) {
    return false;
  }
  for (const [name, expectedPath] of expectedEntries) {
    if (!actualEntries.some((entry) => entry.name === name && entry.path === expectedPath)) {
      return false;
    }
  }
  return true;
}

function isPathCoveredByPackageFiles(path, files) {
  return files.some((entry) => {
    const normalized = normalizePackagePath(entry);
    if (normalized.endsWith("/")) {
      return path.startsWith(normalized);
    }
    return path === normalized || path.startsWith(`${normalized}/`);
  });
}

function isForbiddenPackageFileEntry(entry) {
  const normalized = normalizePackagePath(entry);
  return forbiddenPackageFileEntries.has(normalized)
    || forbiddenPackageFilePrefixes.some((prefix) => normalized.startsWith(prefix))
    || normalized.startsWith("../")
    || hasParentTraversalSegment(normalized)
    || isAbsolute(normalized);
}

function isForbiddenPackageEntrypointPath(path) {
  const normalized = normalizePackagePath(path);
  return normalized.startsWith("../")
    || hasParentTraversalSegment(normalized)
    || isAbsolute(normalized)
    || forbiddenPackageFileEntries.has(normalized)
    || forbiddenPackageFilePrefixes.some((prefix) => normalized.startsWith(prefix));
}

function mapEntrypointToSource(manifestPath, entrypoint) {
  const normalized = normalizePackagePath(entrypoint.path);
  if (!normalized.startsWith("dist/")) {
    return null;
  }
  const packageRelativeOutput = normalized.slice("dist/".length);
  let packageRelativeSource = null;
  if (packageRelativeOutput.endsWith(".d.ts")) {
    packageRelativeSource = packageRelativeOutput.replace(/\.d\.ts$/, ".ts");
  } else if (/\.(?:cjs|js|mjs)$/.test(packageRelativeOutput)) {
    packageRelativeSource = packageRelativeOutput.replace(/\.(?:cjs|js|mjs)$/, ".ts");
  }
  if (!packageRelativeSource) {
    return null;
  }
  const packageDirectory = manifestPath.replace(/\/package\.json$/, "");
  const sourcePath = normalizePackagePath(`${packageDirectory}/${packageRelativeSource}`);
  return {
    ...entrypoint,
    sourcePath,
    sourceExists: existsSync(join(root, sourcePath))
  };
}

function expectedTypesEntrypointForMain(main) {
  const normalized = normalizePackagePath(main);
  if (!normalized.startsWith("dist/") || !/\.(?:cjs|js|mjs)$/.test(normalized)) {
    return null;
  }
  return normalized.replace(/\.(?:cjs|js|mjs)$/, ".d.ts");
}

function getRootExportCondition(exportsValue) {
  if (typeof exportsValue === "string") {
    return {
      import: normalizePackagePath(exportsValue),
      types: null
    };
  }
  if (!isPlainObject(exportsValue)) {
    return null;
  }
  const rootExport = exportsValue["."];
  if (typeof rootExport === "string") {
    return {
      import: normalizePackagePath(rootExport),
      types: null
    };
  }
  if (isPlainObject(rootExport)) {
    return {
      import: typeof rootExport.import === "string" ? normalizePackagePath(rootExport.import) : null,
      types: typeof rootExport.types === "string" ? normalizePackagePath(rootExport.types) : null
    };
  }
  if (typeof exportsValue.import === "string" || typeof exportsValue.types === "string") {
    return {
      import: typeof exportsValue.import === "string" ? normalizePackagePath(exportsValue.import) : null,
      types: typeof exportsValue.types === "string" ? normalizePackagePath(exportsValue.types) : null
    };
  }
  return null;
}

function normalizeRepository(repository) {
  if (typeof repository === "string") {
    return {
      type: null,
      url: repository,
      directory: null,
      validShape: false
    };
  }
  if (!isPlainObject(repository)) {
    return {
      type: null,
      url: null,
      directory: null,
      validShape: false
    };
  }
  return {
    type: typeof repository.type === "string" ? repository.type : null,
    url: typeof repository.url === "string" ? repository.url : null,
    directory: typeof repository.directory === "string" ? normalizePackagePath(repository.directory) : null,
    validShape: true
  };
}

function validatePublishConfig(manifest, manifestPath) {
  if (manifest.publishConfig === undefined) {
    return null;
  }
  if (!isPlainObject(manifest.publishConfig)) {
    addIssue("package_publish_config_invalid", "Publishable package publishConfig must be an object when declared.", {
      path: manifestPath,
      name: manifest.name ?? null,
      actualType: Array.isArray(manifest.publishConfig) ? "array" : typeof manifest.publishConfig
    });
    return manifest.publishConfig;
  }
  const unknownKeys = Object.keys(manifest.publishConfig).filter((key) => !allowedPublishConfigKeys.has(key));
  if (unknownKeys.length > 0) {
    addIssue("package_publish_config_unknown_key", "Publishable package publishConfig must not override package content or entrypoint fields.", {
      path: manifestPath,
      name: manifest.name ?? null,
      keys: unknownKeys
    });
  }
  if (manifest.publishConfig.access !== undefined && !allowedPublishConfigAccess.has(manifest.publishConfig.access)) {
    addIssue("package_publish_config_access_invalid", "Publishable package publishConfig.access must be public or restricted when declared.", {
      path: manifestPath,
      name: manifest.name ?? null,
      actual: manifest.publishConfig.access
    });
  }
  if (manifest.publishConfig.registry !== undefined && !allowedPublishConfigRegistries.has(manifest.publishConfig.registry)) {
    addIssue("package_publish_config_registry_invalid", "Publishable package publishConfig.registry must target the npm registry when declared.", {
      path: manifestPath,
      name: manifest.name ?? null,
      actual: manifest.publishConfig.registry
    });
  }
  if (manifest.publishConfig.tag !== undefined && (typeof manifest.publishConfig.tag !== "string" || !/^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(manifest.publishConfig.tag))) {
    addIssue("package_publish_config_tag_invalid", "Publishable package publishConfig.tag must be a valid npm dist-tag when declared.", {
      path: manifestPath,
      name: manifest.name ?? null,
      actual: manifest.publishConfig.tag
    });
  }
  if (manifest.publishConfig.provenance !== undefined && typeof manifest.publishConfig.provenance !== "boolean") {
    addIssue("package_publish_config_provenance_invalid", "Publishable package publishConfig.provenance must be boolean when declared.", {
      path: manifestPath,
      name: manifest.name ?? null,
      actual: manifest.publishConfig.provenance
    });
  }
  return manifest.publishConfig;
}

function parseIgnoreLine(line) {
  const [sourceText, path] = line.split("\t");
  const match = /^(.*):(\d+):(.*)$/.exec(sourceText ?? "");
  return {
    path: path ?? "",
    ignored: Boolean(path),
    source: match?.[1] ?? null,
    line: match ? Number(match[2]) : null,
    pattern: match?.[3] ?? null
  };
}

function discoverWorkspacePackageManifests() {
  const packagesPath = join(root, "packages");
  if (!existsSync(packagesPath)) {
    addIssue("workspace_packages_missing", "Workspace packages directory is required for publication boundary checks.", {
      path: "packages"
    });
    return [];
  }
  return readdirSync(packagesPath)
    .filter((name) => statSync(join(packagesPath, name)).isDirectory())
    .sort()
    .map((name) => `packages/${name}/package.json`);
}

const trackedDocs = lines(runGit(["ls-files"]).stdout)
  .filter((path) => /(^docs\/|\.md$)/.test(path))
  .sort();
const expectedDocs = [...expectedTrackedDocs].sort();

const missingDocs = expectedDocs.filter((path) => !trackedDocs.includes(path));
const unexpectedDocs = trackedDocs.filter((path) => !expectedDocs.includes(path));
if (missingDocs.length > 0 || unexpectedDocs.length > 0) {
  addIssue("tracked_docs_mismatch", "Tracked Markdown/docs boundary does not match the publication allowlist.", {
    expected: expectedDocs,
    actual: trackedDocs,
    missing: missingDocs,
    unexpected: unexpectedDocs
  });
}

const trackedInternalPaths = lines(runGit(["ls-files", "--", ...requiredIgnoredPaths]).stdout).sort();
if (trackedInternalPaths.length > 0) {
  addIssue("internal_paths_tracked", "Internal-only paths must not be tracked by git.", {
    paths: trackedInternalPaths
  });
}

const ignoreResult = runGit(["check-ignore", "-v", "--", ...requiredIgnoredPaths], { allowFailure: true });
const ignoredPaths = lines(ignoreResult.stdout).map(parseIgnoreLine);
const ignoredPathSet = new Set(ignoredPaths.map((item) => item.path));
const unignoredPaths = requiredIgnoredPaths.filter((path) => !ignoredPathSet.has(path));
if (unignoredPaths.length > 0) {
  addIssue("internal_paths_not_ignored", "Required internal-only paths are not ignored by git.", {
    paths: unignoredPaths
  });
}

const packageManifestBoundary = [];
let rootRepository = null;
let rootNodeEngine = null;
let rootLicense = null;
const workspacePackageManifests = discoverWorkspacePackageManifests();
const rootPackagePath = join(root, rootPackageManifest);
if (!existsSync(rootPackagePath)) {
  addIssue("package_manifest_missing", "Root package manifest is required for publication boundary checks.", {
    path: rootPackageManifest
  });
} else {
  const rootPackageJson = readJsonFile(rootPackagePath);
  if (rootPackageJson && rootPackageJson.private !== true) {
    addIssue("root_package_not_private", "Workspace root package must remain private.", {
      path: rootPackageManifest,
      actual: rootPackageJson.private ?? null
    });
  }
  if (rootPackageJson) {
    rootNodeEngine = rootPackageJson.engines?.node ?? null;
    rootLicense = typeof rootPackageJson.license === "string" ? rootPackageJson.license : null;
    if (rootNodeEngine !== requiredNodeEngine) {
      addIssue("root_package_node_engine_mismatch", "Workspace root package must keep the validated Node engine range for publication metadata.", {
        path: rootPackageManifest,
        expected: requiredNodeEngine,
        actual: rootNodeEngine
      });
    }
    rootRepository = normalizeRepository(rootPackageJson.repository);
    if (!rootRepository.validShape || rootRepository.type !== "git" || !rootRepository.url) {
      addIssue("root_package_repository_invalid", "Workspace root package must declare a git repository object used by publishable packages.", {
        path: rootPackageManifest,
        repository: rootPackageJson.repository ?? null
      });
    }
  }
}

for (const manifestPath of workspacePackageManifests) {
  const absolutePath = join(root, manifestPath);
  if (!existsSync(absolutePath)) {
    addIssue("package_manifest_missing", "Workspace package manifest is required for publication boundary checks.", {
      path: manifestPath
    });
    continue;
  }
  const manifest = readJsonFile(absolutePath);
  if (!manifest) {
    continue;
  }
  const files = Array.isArray(manifest.files)
    ? manifest.files.filter((entry) => typeof entry === "string")
    : [];
  const filesNormalized = files.map(normalizePackagePath);
  const forbiddenFiles = filesNormalized.filter(isForbiddenPackageFileEntry);
  const hasDist = filesNormalized.some((entry) => entry === "dist" || entry === "dist/" || entry.startsWith("dist/"));
  const mainEntrypoint = typeof manifest.main === "string" ? normalizePackagePath(manifest.main) : null;
  const typesEntrypoint = typeof manifest.types === "string" ? normalizePackagePath(manifest.types) : null;
  const expectedTypesEntrypoint = mainEntrypoint ? expectedTypesEntrypointForMain(mainEntrypoint) : null;
  const rootExportEntrypoints = getRootExportCondition(manifest.exports);
  const entrypoints = collectPackageEntrypoints(manifest);
  const binManifest = collectPackageBinEntries(manifest);
  const entrypointSources = entrypoints
    .filter((entrypoint) => !isForbiddenPackageEntrypointPath(entrypoint.path))
    .map((entrypoint) => mapEntrypointToSource(manifestPath, entrypoint))
    .filter(Boolean);
  const repository = normalizeRepository(manifest.repository);
  const publishConfig = validatePublishConfig(manifest, manifestPath);
  packageManifestBoundary.push({
    path: manifestPath,
    name: typeof manifest.name === "string" ? manifest.name : null,
    private: manifest.private ?? null,
    type: manifest.type ?? null,
    files: filesNormalized,
    entrypoints,
    entrypointSources,
    engines: isPlainObject(manifest.engines) ? manifest.engines : null,
    repository,
    license: typeof manifest.license === "string" ? manifest.license : null,
    mainEntrypoint,
    typesEntrypoint,
    expectedTypesEntrypoint,
    rootExportEntrypoints,
    binManifest: {
      shape: binManifest.shape,
      actual: binManifest.entries
    },
    publishConfig: publishConfig ?? null
  });
  if (typeof manifest.private !== "boolean") {
    addIssue("package_private_flag_missing", "Workspace packages must explicitly declare private true or false.", {
      path: manifestPath,
      name: manifest.name ?? null
    });
  }
  if (privateWorkspacePackagePaths.has(manifestPath)) {
    if (manifest.private !== true) {
      addIssue("package_private_flag_must_be_true", "Private compatibility workspace packages must remain private.", {
        path: manifestPath,
        name: manifest.name ?? null,
        actual: manifest.private ?? null
      });
    }
    if (manifest.main !== undefined || manifest.types !== undefined || manifest.bin !== undefined) {
      addIssue("private_package_public_entrypoint_present", "Private compatibility workspace packages must not publish public entrypoints.", {
        path: manifestPath,
        name: manifest.name ?? null,
        main: manifest.main ?? null,
        types: manifest.types ?? null,
        bin: manifest.bin ?? null
      });
    }
  } else if (manifest.private !== true) {
    const expectedDirectory = manifestPath.replace(/\/package\.json$/, "");
    if (manifest.type !== "module") {
      addIssue("package_type_module_required", "Publishable workspace packages must declare type=module for emitted JavaScript entrypoints.", {
        path: manifestPath,
        name: manifest.name ?? null,
        expected: "module",
        actual: manifest.type ?? null
      });
    }
    if (manifest.engines?.node !== rootNodeEngine || manifest.engines?.node !== requiredNodeEngine) {
      addIssue("package_node_engine_mismatch", "Publishable workspace packages must declare the same Node engine range as the root workspace.", {
        path: manifestPath,
        name: manifest.name ?? null,
        expected: rootNodeEngine ?? requiredNodeEngine,
        actual: manifest.engines?.node ?? null
      });
    }
    if (
      !repository.validShape
      || repository.type !== "git"
      || repository.url !== rootRepository?.url
      || repository.directory !== expectedDirectory
    ) {
      addIssue("package_repository_mismatch", "Publishable workspace packages must declare the root git repository with their package directory.", {
        path: manifestPath,
        name: manifest.name ?? null,
        expected: {
          type: "git",
          url: rootRepository?.url ?? null,
          directory: expectedDirectory
        },
        actual: manifest.repository ?? null
      });
    }
    if (rootLicense && manifest.license !== rootLicense) {
      addIssue("package_license_mismatch", "Publishable workspace packages must use the root package license when a root license is declared.", {
        path: manifestPath,
        name: manifest.name ?? null,
        expected: rootLicense,
        actual: manifest.license ?? null
      });
    }
    if (!rootLicense && typeof manifest.license === "string") {
      addIssue("package_license_without_root_source", "Publishable workspace package licenses must not diverge without a root license source.", {
        path: manifestPath,
        name: manifest.name ?? null,
        actual: manifest.license
      });
    }
    if (!binManifest.validShape || !packageBinEntriesMatch(binManifest.entries, new Map())) {
      addIssue("package_bin_manifest_mismatch", "Publishable workspace package bin commands must match the approved CLI surface exactly.", {
        path: manifestPath,
        name: manifest.name ?? null,
        actualShape: binManifest.shape,
        actual: binManifest.entries,
        expected: []
      });
    }
    if (expectedTypesEntrypoint && typesEntrypoint !== expectedTypesEntrypoint) {
      addIssue("package_types_entrypoint_mismatch", "Publishable workspace packages with a dist JavaScript main entrypoint must declare the matching declaration entrypoint.", {
        path: manifestPath,
        name: manifest.name ?? null,
        main: mainEntrypoint,
        expected: expectedTypesEntrypoint,
        actual: typesEntrypoint
      });
    }
    if (rootExportEntrypoints?.import && mainEntrypoint && rootExportEntrypoints.import !== mainEntrypoint) {
      addIssue("package_exports_main_mismatch", "Publishable workspace package root export import entrypoint must match package main.", {
        path: manifestPath,
        name: manifest.name ?? null,
        expected: mainEntrypoint,
        actual: rootExportEntrypoints.import
      });
    }
    if (rootExportEntrypoints && typesEntrypoint && rootExportEntrypoints.types !== typesEntrypoint) {
      addIssue("package_exports_types_mismatch", "Publishable workspace package root export types entrypoint must match package types.", {
        path: manifestPath,
        name: manifest.name ?? null,
        expected: typesEntrypoint,
        actual: rootExportEntrypoints.types
      });
    }
    if (filesNormalized.length === 0) {
      addIssue("package_files_allowlist_missing", "Publishable workspace packages must declare a package files allowlist.", {
        path: manifestPath,
        name: manifest.name ?? null
      });
    }
    if (!hasDist) {
      addIssue("package_files_dist_missing", "Publishable workspace packages must include dist in the package files allowlist.", {
        path: manifestPath,
        name: manifest.name ?? null,
        files: filesNormalized
      });
    }
    if (forbiddenFiles.length > 0) {
      addIssue("package_files_forbidden_entry", "Package files allowlist must not include source, docs, or local agent context entries.", {
        path: manifestPath,
        name: manifest.name ?? null,
        entries: forbiddenFiles
      });
    }
    const forbiddenEntrypoints = entrypoints.filter((entrypoint) => isForbiddenPackageEntrypointPath(entrypoint.path));
    if (forbiddenEntrypoints.length > 0) {
      addIssue("package_entrypoint_forbidden_path", "Publishable package entrypoints must not target source, docs, local agent context, absolute paths, or parent-traversal paths.", {
        path: manifestPath,
        name: manifest.name ?? null,
        entrypoints: forbiddenEntrypoints
      });
    }
    const uncoveredEntrypoints = entrypoints
      .filter((entrypoint) => !isForbiddenPackageEntrypointPath(entrypoint.path))
      .filter((entrypoint) => !isPathCoveredByPackageFiles(entrypoint.path, filesNormalized));
    if (uncoveredEntrypoints.length > 0) {
      addIssue("package_entrypoint_not_allowlisted", "Publishable package entrypoints must be covered by the package files allowlist.", {
        path: manifestPath,
        name: manifest.name ?? null,
        entrypoints: uncoveredEntrypoints,
        files: filesNormalized
      });
    }
    const missingEntrypointSources = entrypointSources.filter((entrypoint) => !entrypoint.sourceExists);
    if (missingEntrypointSources.length > 0) {
      addIssue("package_entrypoint_source_missing", "Publishable package dist entrypoints must map to existing TypeScript source files.", {
        path: manifestPath,
        name: manifest.name ?? null,
        entrypoints: missingEntrypointSources
      });
    }
  }
}

const result = {
  ok: issues.length === 0,
  projectRoot: root,
  trackedDocs,
  expectedTrackedDocs: expectedDocs,
  trackedInternalPaths,
  ignoredPaths,
  requiredIgnoredPaths,
  packageManifestBoundary,
  issueCount: issues.length,
  issues
};

console.log(JSON.stringify(result));

if (!result.ok) {
  process.exit(1);
}
