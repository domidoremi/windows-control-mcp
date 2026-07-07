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
    "@modelcontextprotocol/sdk": "1.29.0",
    "@types/node": "24.0.4",
    typescript: "5.8.3"
  }
};
const requiredWorkspacePackageDevDependencySpecs = {
  "@types/node": "24.0.4",
  typescript: "5.8.3"
};
const requiredWorkspacePackageDependencySpecsByDir = {
  core: {
    dependencies: {
      zod: "4.0.0"
    }
  },
  "maa-provider": {
    optionalDependencies: {
      "@maaxyz/maa-node": "5.10.5"
    }
  },
  mcp: {
    dependencies: {
      "@modelcontextprotocol/sdk": "1.29.0",
      zod: "4.0.0"
    }
  }
};
const requiredBaseTsconfigCompilerOptions = {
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
};
const requiredPackageTsconfigExtends = "../../tsconfig.base.json";
const requiredPackageRootDir = ".";
const requiredPackageOutDir = "dist";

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

function arrayMatches(actual, expected) {
  return Array.isArray(actual)
    && actual.length === expected.length
    && expected.every((value, index) => actual[index] === value);
}

function valueMatches(actual, expected) {
  if (Array.isArray(expected)) {
    return arrayMatches(actual, expected);
  }
  return actual === expected;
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
  addIssue("root_package_type_mismatch", "Root workspace package must stay ESM for local validation scripts and NodeNext packages.", {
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
  message: "Root workspace package must keep the validated toolchain dependency versions.",
  details: {
    packageDir: "."
  }
});

const buildScript = rootPackage?.scripts?.build;
if (buildScript !== "scripts\\go-build-native.cmd") {
  addIssue("go_build_script_mismatch", "Root build script must use the native Go build wrapper.", {
    expected: "scripts\\go-build-native.cmd",
    actual: buildScript ?? null
  });
}

const buildTsScript = rootPackage?.scripts?.["build:ts"];
if (buildTsScript !== "corepack pnpm -r --workspace-concurrency=1 --filter ./packages/* build") {
  addIssue("typescript_build_selector_mismatch", "build:ts must use the validated pnpm workspace selector.", {
    expected: "corepack pnpm -r --workspace-concurrency=1 --filter ./packages/* build",
    actual: buildTsScript ?? null
  });
}

const baseTsconfigPath = join(root, "tsconfig.base.json");
const baseTsconfig = existsSync(baseTsconfigPath) ? readJson(baseTsconfigPath) : null;
if (!baseTsconfig) {
  addIssue("base_tsconfig_missing", "Shared tsconfig.base.json must be present and readable.", {
    path: baseTsconfigPath
  });
} else {
  for (const [option, expected] of Object.entries(requiredBaseTsconfigCompilerOptions)) {
    const actual = baseTsconfig.compilerOptions?.[option];
    if (!valueMatches(actual, expected)) {
      addIssue("base_tsconfig_compiler_option_mismatch", "Shared tsconfig.base.json compiler options must keep the validated NodeNext TypeScript contract.", {
        option,
        expected,
        actual: actual ?? null
      });
    }
  }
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
  addIssue("workspace_file_missing", "pnpm-workspace.yaml must be present.", { path: workspacePath });
}
if (!/^\s*packages:\s*$/m.test(workspaceText) || !/^\s*-\s*["']?packages\/\*["']?\s*$/m.test(workspaceText)) {
  addIssue("workspace_pattern_mismatch", "pnpm-workspace.yaml must include packages/* as the package boundary.", {
    expected: "packages/*"
  });
}

const packagesDir = join(root, "packages");
const workspacePackages = existsSync(packagesDir)
  ? readdirSync(packagesDir)
    .filter((name) => statSync(join(packagesDir, name)).isDirectory())
    .sort()
  : [];
const expectedWorkspacePackageNames = new Set(workspacePackages.map((name) => `@windows-control-mcp/${name}`));
if (workspacePackages.length === 0) {
  addIssue("workspace_packages_missing", "Workspace must contain package directories under packages/.");
}

const packageSummaries = [];
for (const packageDirName of workspacePackages) {
  const manifestPath = join(packagesDir, packageDirName, "package.json");
  const packageDirPath = join(packagesDir, packageDirName);
  const tsconfigPath = join(packageDirPath, "tsconfig.json");
  const manifest = existsSync(manifestPath) ? readJson(manifestPath) : null;
  if (!manifest) {
    addIssue("workspace_package_manifest_missing", "Workspace package must include package.json.", {
      packageDir: packageDirName,
      path: manifestPath
    });
    continue;
  }
  const expectedName = `@windows-control-mcp/${packageDirName}`;
  if (manifest.name !== expectedName) {
    addIssue("workspace_package_name_mismatch", "Workspace package name must match its directory.", {
      packageDir: packageDirName,
      expected: expectedName,
      actual: manifest.name ?? null
    });
  }
  if (typeof rootPackage?.version === "string" && manifest.version !== rootPackage.version) {
    addIssue("workspace_package_version_mismatch", "Workspace package version must match the root workspace version.", {
      packageDir: packageDirName,
      expected: rootPackage.version,
      actual: manifest.version ?? null
    });
  }
  if (manifest.type !== "module") {
    addIssue("workspace_package_type_mismatch", "Workspace package must stay ESM.", {
      packageDir: packageDirName,
      expected: "module",
      actual: manifest.type ?? null
    });
  }
  if (manifest.scripts?.build !== "tsc -p tsconfig.json") {
    addIssue("workspace_build_script_missing", "Workspace package must expose the standard TypeScript build script.", {
      packageDir: packageDirName,
      expected: "tsc -p tsconfig.json",
      actual: manifest.scripts?.build ?? null
    });
  }
  const requiredPackageDependencySpecs = {
    ...requiredWorkspacePackageDependencySpecsByDir[packageDirName],
    devDependencies: requiredWorkspacePackageDevDependencySpecs
  };
  validateRequiredDependencySpecs(manifest, requiredPackageDependencySpecs, {
    code: "workspace_dependency_spec_mismatch",
    message: "Workspace package must keep the validated dependency versions.",
    details: {
      packageDir: packageDirName
    }
  });
  const tsconfig = existsSync(tsconfigPath) ? readJson(tsconfigPath) : null;
  if (!tsconfig) {
    addIssue("workspace_package_tsconfig_missing", "Workspace package must include a readable tsconfig.json.", {
      packageDir: packageDirName,
      path: tsconfigPath
    });
  } else {
    if (tsconfig.extends !== requiredPackageTsconfigExtends) {
      addIssue("workspace_package_tsconfig_extends_mismatch", "Workspace package tsconfig must extend the shared base config.", {
        packageDir: packageDirName,
        expected: requiredPackageTsconfigExtends,
        actual: tsconfig.extends ?? null
      });
    }
    if (tsconfig.compilerOptions?.rootDir !== requiredPackageRootDir) {
      addIssue("workspace_package_tsconfig_root_dir_mismatch", "Workspace package tsconfig must keep rootDir at the package root.", {
        packageDir: packageDirName,
        expected: requiredPackageRootDir,
        actual: tsconfig.compilerOptions?.rootDir ?? null
      });
    }
    if (tsconfig.compilerOptions?.outDir !== requiredPackageOutDir) {
      addIssue("workspace_package_tsconfig_out_dir_mismatch", "Workspace package tsconfig must emit into dist.", {
        packageDir: packageDirName,
        expected: requiredPackageOutDir,
        actual: tsconfig.compilerOptions?.outDir ?? null
      });
    }
    const expectedInclude = existsSync(join(packageDirPath, "test"))
      ? ["src/**/*.ts", "test/**/*.ts"]
      : ["src/**/*.ts"];
    if (!arrayMatches(tsconfig.include, expectedInclude)) {
      addIssue("workspace_package_tsconfig_include_mismatch", "Workspace package tsconfig include patterns must match the package source/test layout.", {
        packageDir: packageDirName,
        expected: expectedInclude,
        actual: Array.isArray(tsconfig.include) ? tsconfig.include : null
      });
    }
  }
  for (const field of dependencyFields) {
    const dependencies = manifest[field];
    if (!dependencies || typeof dependencies !== "object" || Array.isArray(dependencies)) {
      continue;
    }
    for (const [dependencyName, dependencySpec] of Object.entries(dependencies)) {
      if (!dependencyName.startsWith("@windows-control-mcp/")) {
        continue;
      }
      if (!expectedWorkspacePackageNames.has(dependencyName)) {
        addIssue("workspace_internal_dependency_unknown", "Internal workspace dependency must target a discovered workspace package.", {
          packageDir: packageDirName,
          field,
          dependencyName,
          dependencySpec
        });
        continue;
      }
      if (dependencySpec !== "workspace:*") {
        addIssue("workspace_internal_dependency_spec_mismatch", "Internal workspace dependency must use workspace:*.", {
          packageDir: packageDirName,
          field,
          dependencyName,
          expected: "workspace:*",
          actual: dependencySpec
        });
      }
    }
  }
  packageSummaries.push({
    dir: packageDirName,
    name: manifest.name ?? null,
    version: manifest.version ?? null,
    internalDependencyCount: dependencyFields.reduce((count, field) => {
      const dependencies = manifest[field];
      if (!dependencies || typeof dependencies !== "object" || Array.isArray(dependencies)) {
        return count;
      }
      return count + Object.keys(dependencies).filter((name) => name.startsWith("@windows-control-mcp/")).length;
    }, 0),
    requiredDependencySpecs: summarizeRequiredDependencySpecs(manifest, requiredPackageDependencySpecs),
    hasBuild: manifest.scripts?.build === "tsc -p tsconfig.json",
    hasTsconfig: Boolean(tsconfig),
    tsconfigExtends: tsconfig?.extends ?? null,
    tsconfigOutDir: tsconfig?.compilerOptions?.outDir ?? null
  });
}

const result = {
  ok: issues.length === 0,
  projectRoot: root,
  packageManager: rootPackage?.packageManager ?? null,
  rootPackageType: rootPackage?.type ?? null,
  nodeEngine: rootPackage?.engines?.node ?? null,
  rootDependencySpecs: summarizeRequiredDependencySpecs(rootPackage, requiredRootDependencySpecs),
  baseTsconfig: {
    path: "tsconfig.base.json",
    compilerOptions: baseTsconfig?.compilerOptions ?? null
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
