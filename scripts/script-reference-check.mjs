import { existsSync, readdirSync, readFileSync } from "node:fs";
import { isAbsolute, join, relative, resolve } from "node:path";

const defaultRoot = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const argv = process.argv.slice(2);
const root = resolveInputPath(readOption("--root") ?? defaultRoot);
const issues = [];
const checkedReferences = [];
const allowedPnpmBuiltins = new Set([
  "add",
  "audit",
  "bin",
  "config",
  "dedupe",
  "deploy",
  "dlx",
  "env",
  "exec",
  "fetch",
  "help",
  "i",
  "import",
  "init",
  "install",
  "link",
  "list",
  "ls",
  "outdated",
  "pack",
  "patch",
  "patch-commit",
  "patch-remove",
  "prune",
  "publish",
  "rebuild",
  "remove",
  "root",
  "server",
  "setup",
  "store",
  "unlink",
  "update",
  "up",
  "why"
]);
const pnpmOptionsWithValue = new Set([
  "-C",
  "-F",
  "--cache-dir",
  "--config",
  "--dir",
  "--filter",
  "--global-bin-dir",
  "--global-dir",
  "--registry",
  "--store-dir",
  "--userconfig",
  "--virtual-store-dir",
  "--workspace-concurrency"
].map((option) => option.toLowerCase()));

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

function shellWords(command) {
  const words = [];
  let current = "";
  let quote = null;
  for (let index = 0; index < command.length; index += 1) {
    const char = command[index];
    if (quote) {
      if (char === quote) {
        quote = null;
      } else {
        current += char;
      }
      continue;
    }
    if (char === "\"" || char === "'") {
      quote = char;
      continue;
    }
    if (/\s/.test(char)) {
      if (current.length > 0) {
        words.push(current);
        current = "";
      }
      continue;
    }
    current += char;
  }
  if (current.length > 0) {
    words.push(current);
  }
  return words;
}

function normalizeScriptPath(path) {
  return path.replace(/\\/g, "/").replace(/^\.\/+/, "");
}

function isGeneratedOrGlob(path) {
  const normalized = normalizeScriptPath(path);
  return normalized.includes("*") || normalized.includes("/dist/");
}

function shouldCheckNodePath(path) {
  const normalized = normalizeScriptPath(path);
  return !isGeneratedOrGlob(normalized)
    && (normalized.startsWith("scripts/") || normalized.endsWith(".mjs"));
}

function shouldCheckPowerShellPath(path) {
  const normalized = normalizeScriptPath(path);
  return !isGeneratedOrGlob(normalized)
    && (normalized.startsWith("scripts/") || normalized.endsWith(".ps1"));
}

function shouldCheckCommandPath(path) {
  const normalized = normalizeScriptPath(path);
  return !isGeneratedOrGlob(normalized)
    && (normalized.startsWith("scripts/") || /\.(cmd|bat|ps1)$/i.test(normalized));
}

function executableName(word) {
  return normalizeScriptPath(word)
    .split("/")
    .pop()
    .toLowerCase()
    .replace(/\.(cmd|exe|ps1)$/, "");
}

function isExecutable(word, name) {
  return executableName(word) === name;
}

function isCommandSeparator(word) {
  return word === "&&" || word === "||" || word === ";";
}

function pnpmOptionConsumesValue(word) {
  const lower = word.toLowerCase();
  return !lower.includes("=") && pnpmOptionsWithValue.has(lower);
}

function pnpmOptionTargetsWorkspace(word) {
  const lower = word.toLowerCase();
  return lower === "-r"
    || lower === "--recursive"
    || lower === "-F".toLowerCase()
    || lower === "--filter"
    || lower.startsWith("--filter=");
}

function nextPnpmOperand(words, startIndex) {
  for (let index = startIndex; index < words.length; index += 1) {
    const word = words[index];
    if (isCommandSeparator(word)) {
      return null;
    }
    if (word === "--") {
      continue;
    }
    if (word.startsWith("-")) {
      if (pnpmOptionConsumesValue(word) && words[index + 1] && !words[index + 1].startsWith("-")) {
        index += 1;
      }
      continue;
    }
    return { word, index };
  }
  return null;
}

function pnpmStartIndices(words) {
  const starts = [];
  for (let index = 0; index < words.length; index += 1) {
    if (isExecutable(words[index], "corepack") && words[index + 1] && isExecutable(words[index + 1], "pnpm")) {
      starts.push(index + 2);
      index += 1;
      continue;
    }
    if (isExecutable(words[index], "pnpm")) {
      starts.push(index + 1);
    }
  }
  return starts;
}

function pnpmUsesWorkspaceScope(words, startIndex, endIndex) {
  for (let index = startIndex; index < endIndex; index += 1) {
    const word = words[index];
    if (isCommandSeparator(word)) {
      return false;
    }
    if (pnpmOptionTargetsWorkspace(word)) {
      return true;
    }
    if (word.startsWith("-") && pnpmOptionConsumesValue(word) && words[index + 1] && !words[index + 1].startsWith("-")) {
      index += 1;
    }
  }
  return false;
}

function pnpmFilterValues(words, startIndex, endIndex) {
  const values = [];
  for (let index = startIndex; index < endIndex; index += 1) {
    const word = words[index];
    if (isCommandSeparator(word)) {
      break;
    }
    const lower = word.toLowerCase();
    if (lower.startsWith("--filter=")) {
      values.push(word.slice(word.indexOf("=") + 1));
      continue;
    }
    if ((lower === "--filter" || lower === "-f") && words[index + 1]) {
      values.push(words[index + 1]);
      index += 1;
      continue;
    }
    if (word.startsWith("-") && pnpmOptionConsumesValue(word) && words[index + 1] && !words[index + 1].startsWith("-")) {
      index += 1;
    }
  }
  return values;
}

function resolvePnpmOptionDir(scriptName, command, rawPath, baseDir) {
  const resolved = resolve(baseDir, rawPath);
  const relativePath = normalizeScriptPath(relative(root, resolved));
  if (relativePath.startsWith("..") || isAbsolute(relativePath)) {
    addIssue("pnpm_dir_outside_root", "Package script uses a pnpm working directory outside the project root.", {
      scriptName,
      command,
      path: rawPath
    });
    return baseDir;
  }
  return resolved;
}

function pnpmCommandBaseDir(scriptName, command, words, startIndex, endIndex, fallbackBaseDir) {
  let baseDir = fallbackBaseDir;
  for (let index = startIndex; index < endIndex; index += 1) {
    const word = words[index];
    if (isCommandSeparator(word)) {
      break;
    }
    const lower = word.toLowerCase();
    if (lower.startsWith("--dir=")) {
      baseDir = resolvePnpmOptionDir(scriptName, command, word.slice(word.indexOf("=") + 1), fallbackBaseDir);
      continue;
    }
    if ((word === "-C" || lower === "--dir") && words[index + 1]) {
      baseDir = resolvePnpmOptionDir(scriptName, command, words[index + 1], fallbackBaseDir);
      index += 1;
      continue;
    }
    if (word.startsWith("-") && pnpmOptionConsumesValue(word) && words[index + 1] && !words[index + 1].startsWith("-")) {
      index += 1;
    }
  }
  return baseDir;
}

function filteredPnpmExecBaseDir(words, startIndex, endIndex, fallbackBaseDir) {
  const matches = new Set();
  for (const value of pnpmFilterValues(words, startIndex, endIndex)) {
    const normalized = normalizeScriptPath(value);
    const packagePathMatch = /^packages\/([^/*.[\]{}()]+)$/.exec(normalized);
    const packageDir = packagePathMatch?.[1] ?? null;
    if (packageDir && workspacePackageBaseDirsByDir.has(packageDir)) {
      matches.add(workspacePackageBaseDirsByDir.get(packageDir));
      continue;
    }
    if (workspacePackageBaseDirsByName.has(normalized)) {
      matches.add(workspacePackageBaseDirsByName.get(normalized));
    }
  }
  return matches.size === 1 ? [...matches][0] : fallbackBaseDir;
}

function packageScriptScopeForBaseDir(baseDir) {
  const packageInfo = workspacePackageInfoByBaseDir.get(resolve(baseDir));
  return packageInfo ? { kind: "package", packageInfo } : { kind: "root", packageInfo: null };
}

function checkReference(scriptName, command, kind, rawPath, baseDir = root) {
  const normalized = normalizeScriptPath(rawPath);
  const resolved = resolve(baseDir, normalized);
  const relativePath = normalizeScriptPath(relative(root, resolved));
  if (relativePath.startsWith("..") || isAbsolute(relativePath)) {
    addIssue("script_reference_outside_root", "Package script references a path outside the project root.", {
      scriptName,
      command,
      kind,
      path: rawPath
    });
    return;
  }
  const exists = existsSync(resolved);
  checkedReferences.push({
    scriptName,
    kind,
    baseDir: normalizeScriptPath(relative(root, baseDir)) || ".",
    path: relativePath,
    exists
  });
  if (!exists) {
    addIssue("script_reference_missing", "Package script references a missing local file.", {
      scriptName,
      command,
      kind,
      path: relativePath
    });
  }
}

function checkPackageScriptReference(scriptName, command, referencedScript, scope) {
  const existsInRoot = rootScriptNames.has(referencedScript);
  const existsInWorkspace = workspaceScriptNames.has(referencedScript);
  const existsInPackage = scope.kind === "package"
    ? scope.packageInfo.scriptNames.has(referencedScript)
    : null;
  const exists = scope.kind === "workspace"
    ? existsInWorkspace
    : scope.kind === "package"
      ? existsInPackage
      : existsInRoot;
  checkedReferences.push({
    scriptName,
    kind: "package-script",
    scope: scope.kind,
    packageDir: scope.packageInfo?.packageDir ?? null,
    packageName: scope.packageInfo?.packageName ?? null,
    script: referencedScript,
    existsInRoot,
    existsInWorkspace,
    existsInPackage,
    exists
  });
  if (!exists) {
    addIssue("package_script_reference_missing", "Package script invokes a missing package script.", {
      scriptName,
      command,
      referencedScript,
      scope: scope.kind,
      packageDir: scope.packageInfo?.packageDir ?? null,
      packageName: scope.packageInfo?.packageName ?? null,
      existsInRoot,
      existsInWorkspace,
      existsInPackage
    });
  }
}

function inspectPnpmScriptReferences(scriptName, command, words, baseDir) {
  for (const startIndex of pnpmStartIndices(words)) {
    const commandOperand = nextPnpmOperand(words, startIndex);
    if (!commandOperand) {
      continue;
    }
    const baseDirBeforeCommand = pnpmCommandBaseDir(scriptName, command, words, startIndex, commandOperand.index, baseDir);
    const pnpmCommand = commandOperand.word;
    if (pnpmCommand === "run" || pnpmCommand === "run-script") {
      const scriptOperand = nextPnpmOperand(words, commandOperand.index + 1);
      if (scriptOperand) {
        const commandBaseDir = pnpmCommandBaseDir(scriptName, command, words, commandOperand.index + 1, scriptOperand.index, baseDirBeforeCommand);
        const scope = pnpmUsesWorkspaceScope(words, startIndex, commandOperand.index)
          || pnpmUsesWorkspaceScope(words, commandOperand.index + 1, scriptOperand.index)
          ? { kind: "workspace", packageInfo: null }
          : packageScriptScopeForBaseDir(commandBaseDir);
        checkPackageScriptReference(scriptName, command, scriptOperand.word, scope);
      }
      continue;
    }
    if (pnpmCommand === "exec") {
      const executableOperand = nextPnpmOperand(words, commandOperand.index + 1);
      if (executableOperand) {
        const execCommandBaseDir = pnpmCommandBaseDir(scriptName, command, words, commandOperand.index + 1, executableOperand.index, baseDirBeforeCommand);
        const execBaseDir = filteredPnpmExecBaseDir(words, startIndex, commandOperand.index, execCommandBaseDir);
        const segmentEnd = words.findIndex((word, index) => index > executableOperand.index && isCommandSeparator(word));
        const executableSegment = words.slice(
          executableOperand.index,
          segmentEnd === -1 ? words.length : segmentEnd
        );
        inspectExecutableSegment(scriptName, command, executableSegment, execBaseDir);
      }
      continue;
    }
    if (!allowedPnpmBuiltins.has(pnpmCommand)) {
      const scope = pnpmUsesWorkspaceScope(words, startIndex, commandOperand.index)
        ? { kind: "workspace", packageInfo: null }
        : packageScriptScopeForBaseDir(baseDirBeforeCommand);
      checkPackageScriptReference(scriptName, command, pnpmCommand, scope);
    }
  }
}

function commandSegments(words) {
  const segments = [];
  let current = [];
  for (const word of words) {
    if (isCommandSeparator(word)) {
      if (current.length > 0) {
        segments.push(current);
        current = [];
      }
      continue;
    }
    current.push(word);
  }
  if (current.length > 0) {
    segments.push(current);
  }
  return segments;
}

function inspectExecutableSegment(scriptName, command, words, baseDir) {
  const directScriptIndex = words[0] === "&" || words[0] === "." ? 1 : 0;
  if (words[directScriptIndex] && shouldCheckCommandPath(words[directScriptIndex])) {
    checkReference(scriptName, command, "command-file", words[directScriptIndex], baseDir);
    return;
  }
  if (words[directScriptIndex] && shouldCheckPowerShellPath(words[directScriptIndex])) {
    checkReference(scriptName, command, "powershell-command-file", words[directScriptIndex], baseDir);
    return;
  }

  const executable = words[0].toLowerCase();
  if (executable === "node" || executable.endsWith("/node") || executable.endsWith("\\node")) {
    for (const word of words.slice(1)) {
      if (word.startsWith("-")) {
        continue;
      }
      if (shouldCheckNodePath(word)) {
        checkReference(scriptName, command, "node", word, baseDir);
      }
    }
    return;
  }

  if (executable === "powershell" || executable === "pwsh" || executable.endsWith("/powershell") || executable.endsWith("\\powershell")) {
    const fileIndex = words.findIndex((word) => word.toLowerCase() === "-file");
    if (fileIndex !== -1 && words[fileIndex + 1]) {
      checkReference(scriptName, command, "powershell-file", words[fileIndex + 1], baseDir);
      return;
    }
    const commandIndex = words.findIndex((word) => word.toLowerCase() === "-command" || word.toLowerCase() === "-c");
    if (commandIndex !== -1 && words[commandIndex + 1]) {
      inspectScript(scriptName, words.slice(commandIndex + 1).join(" "), baseDir);
    }
    return;
  }

  if (executable === "dotnet" || executable.endsWith("/dotnet") || executable.endsWith("\\dotnet")) {
    for (const word of words.slice(1)) {
      if (normalizeScriptPath(word).endsWith(".csproj")) {
        checkReference(scriptName, command, "dotnet-project", word, baseDir);
      }
    }
  }
}

function inspectScript(scriptName, command, baseDir = root) {
  const words = shellWords(command);
  if (words.length === 0) {
    return;
  }
  inspectPnpmScriptReferences(scriptName, command, words, baseDir);
  for (const segment of commandSegments(words)) {
    inspectExecutableSegment(scriptName, command, segment, baseDir);
  }
}

const packageJsonPath = join(root, "package.json");
const packageJson = existsSync(packageJsonPath) ? readJson(packageJsonPath) : null;
if (!packageJson) {
  addIssue("root_package_missing", "Root package.json is missing or unreadable.", { path: packageJsonPath });
}

const scripts = packageJson?.scripts ?? {};
const rootScriptNames = new Set(Object.keys(scripts));
const workspaceScriptNames = new Set();
const workspaceScripts = [];
const workspacePackageBaseDirsByDir = new Map();
const workspacePackageBaseDirsByName = new Map();
const workspacePackageInfoByBaseDir = new Map();
const packagesDir = join(root, "packages");
if (existsSync(packagesDir)) {
  for (const entry of readdirSync(packagesDir, { withFileTypes: true })) {
    if (!entry.isDirectory()) {
      continue;
    }
    const workspacePackageJsonPath = join(packagesDir, entry.name, "package.json");
    if (!existsSync(workspacePackageJsonPath)) {
      continue;
    }
    const workspacePackageJson = readJson(workspacePackageJsonPath);
    const workspacePackageBaseDir = join(packagesDir, entry.name);
    workspacePackageBaseDirsByDir.set(entry.name, workspacePackageBaseDir);
    if (typeof workspacePackageJson?.name === "string") {
      workspacePackageBaseDirsByName.set(workspacePackageJson.name, workspacePackageBaseDir);
    }
    const workspacePackageScripts = workspacePackageJson?.scripts ?? {};
    const scriptNames = new Set(Object.keys(workspacePackageScripts));
    workspacePackageInfoByBaseDir.set(resolve(workspacePackageBaseDir), {
      packageDir: entry.name,
      packageName: typeof workspacePackageJson?.name === "string" ? workspacePackageJson.name : null,
      scriptNames
    });
    for (const [scriptName, command] of Object.entries(workspacePackageScripts)) {
      workspaceScriptNames.add(scriptName);
      if (typeof command === "string") {
        workspaceScripts.push({
          packageDir: entry.name,
          scriptName,
          command,
          baseDir: workspacePackageBaseDir
        });
      }
    }
  }
}
for (const [scriptName, command] of Object.entries(scripts)) {
  if (typeof command === "string") {
    inspectScript(scriptName, command);
  }
}
for (const workspaceScript of workspaceScripts) {
  inspectScript(`packages/${workspaceScript.packageDir}:${workspaceScript.scriptName}`, workspaceScript.command, workspaceScript.baseDir);
}

const result = {
  ok: issues.length === 0,
  projectRoot: root,
  packageScriptCount: Object.keys(scripts).length,
  rootPackageScriptCount: rootScriptNames.size,
  workspacePackageScriptCount: workspaceScriptNames.size,
  availablePackageScriptCount: new Set([...rootScriptNames, ...workspaceScriptNames]).size,
  checkedReferenceCount: checkedReferences.length,
  checkedReferences,
  issueCount: issues.length,
  issues
};

console.log(JSON.stringify(result));

if (!result.ok) {
  process.exit(1);
}
