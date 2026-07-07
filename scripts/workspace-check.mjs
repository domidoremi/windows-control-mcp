import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { isAbsolute, join, resolve } from "node:path";

const defaultRoot = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const argv = process.argv.slice(2);
const root = resolveInputPath(readOption("--root") ?? defaultRoot);
const issues = [];
const requiredPackageManager = "pnpm@10.12.1";
const requiredNodeEngine = ">=22 <25";
const forbiddenRootFiles = [
  "package-lock.json",
  "npm-shrinkwrap.json",
  "yarn.lock",
  "bun.lock",
  "bun.lockb"
];
const dependencyFields = [
  "dependencies",
  "devDependencies",
  "optionalDependencies",
  "peerDependencies"
];
const requiredRootDependencySpecs = {
  devDependencies: {
    "@modelcontextprotocol/sdk": "1.29.0"
  }
};
const forbiddenTypeScriptDependencies = new Set(["typescript", "@types/node", "ts-node", "tsx"]);
const forbiddenTypeScriptConfigPaths = [
  "tsconfig.base.json",
  "tsconfig.json"
];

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

function addIssue(code, message, details = {}) {
  issues.push({ code, message, ...details });
}

function readJson(path) {
  try {
    return JSON.parse(readFileSync(path, "utf8").replace(/^\uFEFF/, ""));
  } catch (error) {
    addIssue("json_parse_failed", "Required JSON file could not be parsed.", {
      path,
      error: error instanceof Error ? error.message : String(error)
    });
    return null;
  }
}

function validateRequiredDependencySpecs(manifest, requiredSpecs, issueContext) {
  if (!manifest) {
    return;
  }
  for (const [field, dependencies] of Object.entries(requiredSpecs)) {
    for (const [dependencyName, expected] of Object.entries(dependencies)) {
      const actualDependencies = manifest[field];
      const actual = actualDependencies && typeof actualDependencies === "object" && !Array.isArray(actualDependencies)
        ? actualDependencies[dependencyName]
        : null;
      if (actual !== expected) {
        addIssue(issueContext.code, issueContext.message, {
          ...issueContext.details,
          field,
          dependencyName,
          expected,
          actual: actual ?? null
        });
      }
    }
  }
}

function summarizeRequiredDependencySpecs(manifest, requiredSpecs) {
  const entries = [];
  for (const [field, dependencies] of Object.entries(requiredSpecs)) {
    for (const [dependencyName, expected] of Object.entries(dependencies)) {
      const actualDependencies = manifest?.[field];
      entries.push({
        field,
        dependencyName,
        expected,
        actual: actualDependencies && typeof actualDependencies === "object" && !Array.isArray(actualDependencies)
          ? actualDependencies[dependencyName] ?? null
          : null
      });
    }
  }
  return entries;
}

function dependencyEntries(manifest) {
  const entries = [];
  for (const field of dependencyFields) {
    const dependencies = manifest?.[field];
    if (!dependencies || typeof dependencies !== "object" || Array.isArray(dependencies)) {
      continue;
    }
    for (const [dependencyName, dependencySpec] of Object.entries(dependencies)) {
      entries.push({ field, dependencyName, dependencySpec });
    }
  }
  return entries;
}

function validateNoTypeScriptToolchain(manifest, packageDir) {
  for (const entry of dependencyEntries(manifest)) {
    if (forbiddenTypeScriptDependencies.has(entry.dependencyName)) {
      addIssue("typescript_toolchain_dependency_present", "Go-native workspace must not keep TypeScript toolchain dependencies.", {
        packageDir,
        ...entry
      });
    }
  }
}

const packageJsonPath = join(root, "package.json");
const rootPackage = existsSync(packageJsonPath) ? readJson(packageJsonPath) : null;
if (!rootPackage) {
  addIssue("root_package_missing", "Root package.json is missing or unreadable.", { path: packageJsonPath });
}

if (rootPackage?.packageManager !== requiredPackageManager) {
  addIssue("package_manager_mismatch", "Root packageManager must stay pinned to pnpm.", {
    expected: requiredPackageManager,
    actual: rootPackage?.packageManager ?? null
  });
}

if (rootPackage?.private !== true) {
  addIssue("root_package_not_private", "Root workspace package must stay private.", {
    actual: rootPackage?.private ?? null
  });
}

if (rootPackage?.type !== "module") {
  addIssue("root_package_type_mismatch", "Root workspace package must stay ESM for local validation scripts.", {
    expected: "module",
    actual: rootPackage?.type ?? null
  });
}

if (rootPackage?.engines?.node !== requiredNodeEngine) {
  addIssue("node_engine_mismatch", "Root package must keep the validated Node engine range.", {
    expected: requiredNodeEngine,
    actual: rootPackage?.engines?.node ?? null
  });
}

validateRequiredDependencySpecs(rootPackage, requiredRootDependencySpecs, {
  code: "root_dependency_spec_mismatch",
  message: "Root workspace package must keep the validated Go-native JavaScript helper dependency versions.",
  details: {
    packageDir: "."
  }
});
validateNoTypeScriptToolchain(rootPackage, ".");

const buildScript = rootPackage?.scripts?.build;
if (buildScript !== "scripts\\go-build-native.cmd") {
  addIssue("go_build_script_mismatch", "Root build script must use the native Go build wrapper.", {
    expected: "scripts\\go-build-native.cmd",
    actual: buildScript ?? null
  });
}

if (rootPackage?.scripts?.["build:ts"] !== undefined) {
  addIssue("typescript_build_script_present", "Root package must not expose build:ts after Go-native migration.", {
    actual: rootPackage.scripts["build:ts"]
  });
}

const rootTypeScriptConfigPaths = forbiddenTypeScriptConfigPaths.filter((path) => existsSync(join(root, path)));
if (rootTypeScriptConfigPaths.length > 0) {
  addIssue("typescript_config_present", "Go-native workspace must not keep root TypeScript config files.", {
    paths: rootTypeScriptConfigPaths
  });
}

const lockfilePath = join(root, "pnpm-lock.yaml");
if (!existsSync(lockfilePath)) {
  addIssue("pnpm_lockfile_missing", "pnpm-lock.yaml must be present as the only package lockfile.", {
    path: lockfilePath
  });
}

const forbiddenLockfiles = forbiddenRootFiles.filter((file) => existsSync(join(root, file)));
if (forbiddenLockfiles.length > 0) {
  addIssue("foreign_lockfile_present", "Only pnpm-lock.yaml is allowed at the workspace root.", {
    paths: forbiddenLockfiles
  });
}

const workspacePath = join(root, "pnpm-workspace.yaml");
const workspaceText = existsSync(workspacePath) ? readFileSync(workspacePath, "utf8").replace(/^\uFEFF/, "") : "";
if (!workspaceText) {
  addIssue("workspace_file_missing", "pnpm-workspace.yaml must be present while archived package manifests remain.", { path: workspacePath });
}
if (!/^\s*packages:\s*$/m.test(workspaceText) || !/^\s*-\s*["']?packages\/\*["']?\s*$/m.test(workspaceText)) {
  addIssue("workspace_pattern_mismatch", "pnpm-workspace.yaml must include packages/* as the archived package boundary.", {
    expected: "packages/*"
  });
}

const packagesDir = join(root, "packages");
const workspacePackages = existsSync(packagesDir)
  ? readdirSync(packagesDir)
    .filter((name) => statSync(join(packagesDir, name)).isDirectory())
    .sort()
  : [];
if (workspacePackages.length === 0) {
  addIssue("workspace_packages_missing", "Workspace must contain archived package manifests under packages/ until the archive is removed.", {
    path: "packages"
  });
}

const packageSummaries = [];
for (const packageDirName of workspacePackages) {
  const manifestPath = join(packagesDir, packageDirName, "package.json");
  const packageDirPath = join(packagesDir, packageDirName);
  const relativeManifestPath = `packages/${packageDirName}/package.json`;
  const manifest = existsSync(manifestPath) ? readJson(manifestPath) : null;
  if (!manifest) {
    addIssue("workspace_package_manifest_missing", "Archived workspace package must include package.json.", {
      packageDir: packageDirName,
      path: manifestPath
    });
    continue;
  }
  const expectedName = `@windows-control-mcp/${packageDirName}`;
  if (manifest.name !== expectedName) {
    addIssue("workspace_package_name_mismatch", "Archived workspace package name must match its directory.", {
      packageDir: packageDirName,
      expected: expectedName,
      actual: manifest.name ?? null
    });
  }
  if (typeof rootPackage?.version === "string" && manifest.version !== rootPackage.version) {
    addIssue("workspace_package_version_mismatch", "Archived workspace package version must match the root workspace version.", {
      packageDir: packageDirName,
      expected: rootPackage.version,
      actual: manifest.version ?? null
    });
  }
  if (manifest.private !== true) {
    addIssue("workspace_package_private_mismatch", "Archived workspace package must remain private.", {
      packageDir: packageDirName,
      expected: true,
      actual: manifest.private ?? null
    });
  }
  if (manifest.type !== "module") {
    addIssue("workspace_package_type_mismatch", "Archived workspace package must stay ESM metadata only.", {
      packageDir: packageDirName,
      expected: "module",
      actual: manifest.type ?? null
    });
  }
  if (manifest.engines?.node !== requiredNodeEngine) {
    addIssue("workspace_package_node_engine_mismatch", "Archived workspace package must keep the validated Node engine range.", {
      packageDir: packageDirName,
      expected: requiredNodeEngine,
      actual: manifest.engines?.node ?? null
    });
  }
  if (manifest.scripts && Object.keys(manifest.scripts).length > 0) {
    addIssue("workspace_package_script_present", "Archived metadata-only workspace packages must not expose build, test, or runtime scripts.", {
      packageDir: packageDirName,
      scripts: manifest.scripts
    });
  }
  const dependencies = dependencyEntries(manifest);
  if (dependencies.length > 0) {
    addIssue("workspace_package_dependency_present", "Archived metadata-only workspace packages must not keep runtime or toolchain dependencies.", {
      packageDir: packageDirName,
      dependencies
    });
  }
  validateNoTypeScriptToolchain(manifest, packageDirName);
  const packageTsconfigPath = join(packageDirPath, "tsconfig.json");
  if (existsSync(packageTsconfigPath)) {
    addIssue("workspace_package_tsconfig_present", "Archived metadata-only workspace packages must not keep tsconfig build contracts.", {
      packageDir: packageDirName,
      path: `packages/${packageDirName}/tsconfig.json`
    });
  }
  if (existsSync(join(packageDirPath, "test"))) {
    addIssue("workspace_package_test_dir_present", "Archived metadata-only workspace packages must not keep package-level tests.", {
      packageDir: packageDirName,
      path: `packages/${packageDirName}/test`
    });
  }
  if (existsSync(join(packageDirPath, "dist"))) {
    addIssue("workspace_package_dist_present", "Archived metadata-only workspace packages must not keep generated dist outputs.", {
      packageDir: packageDirName,
      path: `packages/${packageDirName}/dist`
    });
  }
  if (existsSync(join(packageDirPath, "src"))) {
    addIssue("workspace_package_source_dir_present", "Archived metadata-only workspace packages must not keep package source directories.", {
      packageDir: packageDirName,
      path: `packages/${packageDirName}/src`
    });
  }
  packageSummaries.push({
    dir: packageDirName,
    path: relativeManifestPath,
    name: manifest.name ?? null,
    version: manifest.version ?? null,
    private: manifest.private ?? null,
    dependencyCount: dependencies.length,
    hasScripts: Boolean(manifest.scripts && Object.keys(manifest.scripts).length > 0),
    hasTsconfig: existsSync(packageTsconfigPath),
    hasTestDir: existsSync(join(packageDirPath, "test")),
    hasDist: existsSync(join(packageDirPath, "dist")),
    hasSourceDir: existsSync(join(packageDirPath, "src"))
  });
}

const result = {
  ok: issues.length === 0,
  projectRoot: root,
  packageManager: rootPackage?.packageManager ?? null,
  rootPackageType: rootPackage?.type ?? null,
  nodeEngine: rootPackage?.engines?.node ?? null,
  rootDependencySpecs: summarizeRequiredDependencySpecs(rootPackage, requiredRootDependencySpecs),
  goNativeWorkspace: {
    rootBuildScript: buildScript ?? null,
    buildTsPresent: rootPackage?.scripts?.["build:ts"] !== undefined,
    rootTypeScriptConfigPaths,
    forbiddenTypeScriptDependencies: [...forbiddenTypeScriptDependencies].sort()
  },
  workspaceVersion: rootPackage?.version ?? null,
  workspacePattern: "packages/*",
  lockfile: existsSync(lockfilePath) ? "pnpm-lock.yaml" : null,
  forbiddenLockfiles,
  packageCount: packageSummaries.length,
  packages: packageSummaries,
  issueCount: issues.length,
  issues
};

console.log(JSON.stringify(result));

if (!result.ok) {
  process.exit(1);
}
