package devcheck

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"unicode"
)

type ScriptReferenceResult struct {
	OK                          bool             `json:"ok"`
	ProjectRoot                 string           `json:"projectRoot"`
	PackageScriptCount          int              `json:"packageScriptCount"`
	RootPackageScriptCount      int              `json:"rootPackageScriptCount"`
	WorkspacePackageScriptCount int              `json:"workspacePackageScriptCount"`
	AvailablePackageScriptCount int              `json:"availablePackageScriptCount"`
	CheckedReferenceCount       int              `json:"checkedReferenceCount"`
	CheckedReferences           []map[string]any `json:"checkedReferences"`
	IssueCount                  int              `json:"issueCount"`
	Issues                      []Issue          `json:"issues"`
}

type scriptReferencePackageInfo struct {
	packageDir  string
	packageName any
	scriptNames map[string]struct{}
}

type scriptReferencePackageScope struct {
	kind        string
	packageInfo *scriptReferencePackageInfo
}

type scriptReferenceChecker struct {
	root                           string
	issues                         []Issue
	checkedReferences              []map[string]any
	rootScriptNames                map[string]struct{}
	workspaceScriptNames           map[string]struct{}
	workspacePackageBaseDirsByDir  map[string]string
	workspacePackageBaseDirsByName map[string]string
	workspacePackageInfoByBaseDir  map[string]scriptReferencePackageInfo
}

var allowedPnpmBuiltins = stringSetFromSlice([]string{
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
	"why",
})

var pnpmOptionsWithValue = stringSetFromSlice([]string{
	"-c",
	"-f",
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
	"--workspace-concurrency",
})

func CheckScriptReferences(root string) ScriptReferenceResult {
	if root == "" {
		root = DefaultRoot()
	}
	absoluteRoot, err := filepath.Abs(root)
	if err == nil {
		root = absoluteRoot
	}
	checker := &scriptReferenceChecker{
		root:                           filepath.Clean(root),
		issues:                         []Issue{},
		checkedReferences:              []map[string]any{},
		rootScriptNames:                map[string]struct{}{},
		workspaceScriptNames:           map[string]struct{}{},
		workspacePackageBaseDirsByDir:  map[string]string{},
		workspacePackageBaseDirsByName: map[string]string{},
		workspacePackageInfoByBaseDir:  map[string]scriptReferencePackageInfo{},
	}
	return checker.check()
}

func (checker *scriptReferenceChecker) check() ScriptReferenceResult {
	packageJSONPath := filepath.Join(checker.root, "package.json")
	packageJSON, packageOK := checker.readJSON(packageJSONPath)
	if !packageOK {
		checker.addIssue("root_package_missing", "Root package.json is missing or unreadable.", map[string]any{
			"path": packageJSONPath,
		})
	}
	scripts := objectField(packageJSON, "scripts")
	for scriptName := range scripts {
		checker.rootScriptNames[scriptName] = struct{}{}
	}

	workspaceScripts := checker.loadWorkspaceScripts()
	for _, scriptName := range sortedKeys(scripts) {
		if command, ok := scripts[scriptName].(string); ok {
			checker.inspectScript(scriptName, command, checker.root)
		}
	}
	for _, workspaceScript := range workspaceScripts {
		checker.inspectScript(workspaceScript.scriptName, workspaceScript.command, workspaceScript.baseDir)
	}

	available := map[string]struct{}{}
	for key := range checker.rootScriptNames {
		available[key] = struct{}{}
	}
	for key := range checker.workspaceScriptNames {
		available[key] = struct{}{}
	}

	return ScriptReferenceResult{
		OK:                          len(checker.issues) == 0,
		ProjectRoot:                 checker.root,
		PackageScriptCount:          len(scripts),
		RootPackageScriptCount:      len(checker.rootScriptNames),
		WorkspacePackageScriptCount: len(checker.workspaceScriptNames),
		AvailablePackageScriptCount: len(available),
		CheckedReferenceCount:       len(checker.checkedReferences),
		CheckedReferences:           checker.checkedReferences,
		IssueCount:                  len(checker.issues),
		Issues:                      checker.issues,
	}
}

type workspaceScriptReference struct {
	scriptName string
	command    string
	baseDir    string
}

func (checker *scriptReferenceChecker) loadWorkspaceScripts() []workspaceScriptReference {
	workspaceScripts := []workspaceScriptReference{}
	packagesDir := filepath.Join(checker.root, "packages")
	entries, err := os.ReadDir(packagesDir)
	if err != nil {
		return workspaceScripts
	}
	for _, entry := range entries {
		if !entry.IsDir() {
			continue
		}
		workspacePackageJSONPath := filepath.Join(packagesDir, entry.Name(), "package.json")
		if _, err := os.Stat(workspacePackageJSONPath); err != nil {
			continue
		}
		workspacePackageJSON, ok := checker.readJSON(workspacePackageJSONPath)
		if !ok {
			continue
		}
		workspacePackageBaseDir := filepath.Join(packagesDir, entry.Name())
		checker.workspacePackageBaseDirsByDir[entry.Name()] = workspacePackageBaseDir
		packageName := workspacePackageJSON["name"]
		if value, ok := packageName.(string); ok {
			checker.workspacePackageBaseDirsByName[value] = workspacePackageBaseDir
		}
		workspacePackageScripts := objectField(workspacePackageJSON, "scripts")
		scriptNames := map[string]struct{}{}
		for scriptName := range workspacePackageScripts {
			scriptNames[scriptName] = struct{}{}
			checker.workspaceScriptNames[scriptName] = struct{}{}
		}
		checker.workspacePackageInfoByBaseDir[filepath.Clean(workspacePackageBaseDir)] = scriptReferencePackageInfo{
			packageDir:  entry.Name(),
			packageName: packageName,
			scriptNames: scriptNames,
		}
		for _, scriptName := range sortedKeys(workspacePackageScripts) {
			if command, ok := workspacePackageScripts[scriptName].(string); ok {
				workspaceScripts = append(workspaceScripts, workspaceScriptReference{
					scriptName: "packages/" + entry.Name() + ":" + scriptName,
					command:    command,
					baseDir:    workspacePackageBaseDir,
				})
			}
		}
	}
	return workspaceScripts
}

func (checker *scriptReferenceChecker) readJSON(path string) (map[string]any, bool) {
	text, present := readOptionalUTF8(path)
	if !present {
		return map[string]any{}, false
	}
	var value map[string]any
	if err := json.Unmarshal([]byte(text), &value); err != nil {
		checker.addIssue("json_parse_failed", "Required JSON file could not be parsed.", map[string]any{
			"path":  path,
			"error": err.Error(),
		})
		return map[string]any{}, false
	}
	return value, true
}

func (checker *scriptReferenceChecker) inspectScript(scriptName string, command string, baseDir string) {
	words := shellWords(command)
	if len(words) == 0 {
		return
	}
	checker.inspectPnpmScriptReferences(scriptName, command, words, baseDir)
	for _, segment := range commandSegments(words) {
		checker.inspectExecutableSegment(scriptName, command, segment, baseDir)
	}
}

func (checker *scriptReferenceChecker) inspectPnpmScriptReferences(scriptName string, command string, words []string, baseDir string) {
	for _, startIndex := range pnpmStartIndices(words) {
		commandOperand, ok := nextPnpmOperand(words, startIndex)
		if !ok {
			continue
		}
		baseDirBeforeCommand := checker.pnpmCommandBaseDir(scriptName, command, words, startIndex, commandOperand.index, baseDir)
		pnpmCommand := commandOperand.word
		if pnpmCommand == "run" || pnpmCommand == "run-script" {
			scriptOperand, ok := nextPnpmOperand(words, commandOperand.index+1)
			if ok {
				commandBaseDir := checker.pnpmCommandBaseDir(scriptName, command, words, commandOperand.index+1, scriptOperand.index, baseDirBeforeCommand)
				scope := checker.packageScriptScopeForBaseDir(commandBaseDir)
				if pnpmUsesWorkspaceScope(words, startIndex, commandOperand.index) || pnpmUsesWorkspaceScope(words, commandOperand.index+1, scriptOperand.index) {
					scope = scriptReferencePackageScope{kind: "workspace"}
				}
				checker.checkPackageScriptReference(scriptName, command, scriptOperand.word, scope)
			}
			continue
		}
		if pnpmCommand == "exec" {
			executableOperand, ok := nextPnpmOperand(words, commandOperand.index+1)
			if ok {
				execCommandBaseDir := checker.pnpmCommandBaseDir(scriptName, command, words, commandOperand.index+1, executableOperand.index, baseDirBeforeCommand)
				execBaseDir := checker.filteredPnpmExecBaseDir(words, startIndex, commandOperand.index, execCommandBaseDir)
				segmentEnd := len(words)
				for index := executableOperand.index + 1; index < len(words); index++ {
					if isCommandSeparator(words[index]) {
						segmentEnd = index
						break
					}
				}
				checker.inspectExecutableSegment(scriptName, command, words[executableOperand.index:segmentEnd], execBaseDir)
			}
			continue
		}
		if _, builtin := allowedPnpmBuiltins[pnpmCommand]; !builtin {
			scope := checker.packageScriptScopeForBaseDir(baseDirBeforeCommand)
			if pnpmUsesWorkspaceScope(words, startIndex, commandOperand.index) {
				scope = scriptReferencePackageScope{kind: "workspace"}
			}
			checker.checkPackageScriptReference(scriptName, command, pnpmCommand, scope)
		}
	}
}

func (checker *scriptReferenceChecker) inspectExecutableSegment(scriptName string, command string, words []string, baseDir string) {
	if len(words) == 0 {
		return
	}
	directScriptIndex := 0
	if words[0] == "&" || words[0] == "." {
		directScriptIndex = 1
	}
	if directScriptIndex < len(words) && shouldCheckCommandPath(words[directScriptIndex]) {
		checker.checkReference(scriptName, command, "command-file", words[directScriptIndex], baseDir)
		return
	}
	if directScriptIndex < len(words) && shouldCheckPowerShellPath(words[directScriptIndex]) {
		checker.checkReference(scriptName, command, "powershell-command-file", words[directScriptIndex], baseDir)
		return
	}
	executable := strings.ToLower(words[0])
	if executable == "node" || strings.HasSuffix(executable, "/node") || strings.HasSuffix(executable, `\node`) {
		for _, word := range words[1:] {
			if strings.HasPrefix(word, "-") {
				continue
			}
			if shouldCheckNodePath(word) {
				checker.checkReference(scriptName, command, "node", word, baseDir)
			}
		}
		return
	}
	if executable == "powershell" || executable == "pwsh" || strings.HasSuffix(executable, "/powershell") || strings.HasSuffix(executable, `\powershell`) {
		fileIndex := indexOfEqualFold(words, "-file")
		if fileIndex != -1 && fileIndex+1 < len(words) {
			checker.checkReference(scriptName, command, "powershell-file", words[fileIndex+1], baseDir)
			return
		}
		commandIndex := indexOfPowerShellCommand(words)
		if commandIndex != -1 && commandIndex+1 < len(words) {
			checker.inspectScript(scriptName, strings.Join(words[commandIndex+1:], " "), baseDir)
		}
	}
}

func (checker *scriptReferenceChecker) checkReference(scriptName string, command string, kind string, rawPath string, baseDir string) {
	normalized := normalizeScriptPath(rawPath)
	resolved := resolveFromBase(baseDir, normalized)
	relativePath, inside := relativeInside(checker.root, resolved)
	if !inside {
		checker.addIssue("script_reference_outside_root", "Package script references a path outside the project root.", map[string]any{
			"scriptName": scriptName,
			"command":    command,
			"kind":       kind,
			"path":       rawPath,
		})
		return
	}
	_, statErr := os.Stat(resolved)
	exists := statErr == nil
	checker.checkedReferences = append(checker.checkedReferences, map[string]any{
		"scriptName": scriptName,
		"kind":       kind,
		"baseDir":    relativeBase(checker.root, baseDir),
		"path":       relativePath,
		"exists":     exists,
	})
	if !exists {
		checker.addIssue("script_reference_missing", "Package script references a missing local file.", map[string]any{
			"scriptName": scriptName,
			"command":    command,
			"kind":       kind,
			"path":       relativePath,
		})
	}
}

func (checker *scriptReferenceChecker) checkPackageScriptReference(scriptName string, command string, referencedScript string, scope scriptReferencePackageScope) {
	_, existsInRoot := checker.rootScriptNames[referencedScript]
	_, existsInWorkspace := checker.workspaceScriptNames[referencedScript]
	var existsInPackage any = nil
	exists := existsInRoot
	packageDir := any(nil)
	packageName := any(nil)
	if scope.kind == "workspace" {
		exists = existsInWorkspace
	} else if scope.kind == "package" && scope.packageInfo != nil {
		_, packageExists := scope.packageInfo.scriptNames[referencedScript]
		existsInPackage = packageExists
		exists = packageExists
		packageDir = scope.packageInfo.packageDir
		packageName = scope.packageInfo.packageName
	}
	reference := map[string]any{
		"scriptName":        scriptName,
		"kind":              "package-script",
		"scope":             scope.kind,
		"packageDir":        packageDir,
		"packageName":       packageName,
		"script":            referencedScript,
		"existsInRoot":      existsInRoot,
		"existsInWorkspace": existsInWorkspace,
		"existsInPackage":   existsInPackage,
		"exists":            exists,
	}
	checker.checkedReferences = append(checker.checkedReferences, reference)
	if !exists {
		checker.addIssue("package_script_reference_missing", "Package script invokes a missing package script.", map[string]any{
			"scriptName":        scriptName,
			"command":           command,
			"referencedScript":  referencedScript,
			"scope":             scope.kind,
			"packageDir":        packageDir,
			"packageName":       packageName,
			"existsInRoot":      existsInRoot,
			"existsInWorkspace": existsInWorkspace,
			"existsInPackage":   existsInPackage,
		})
	}
}

func (checker *scriptReferenceChecker) pnpmCommandBaseDir(scriptName string, command string, words []string, startIndex int, endIndex int, fallbackBaseDir string) string {
	baseDir := fallbackBaseDir
	for index := startIndex; index < endIndex; index++ {
		word := words[index]
		if isCommandSeparator(word) {
			break
		}
		lower := strings.ToLower(word)
		if strings.HasPrefix(lower, "--dir=") {
			baseDir = checker.resolvePnpmOptionDir(scriptName, command, word[strings.Index(word, "=")+1:], fallbackBaseDir)
			continue
		}
		if (word == "-C" || lower == "--dir") && index+1 < endIndex {
			baseDir = checker.resolvePnpmOptionDir(scriptName, command, words[index+1], fallbackBaseDir)
			index++
			continue
		}
		if strings.HasPrefix(word, "-") && pnpmOptionConsumesValue(word) && index+1 < endIndex && !strings.HasPrefix(words[index+1], "-") {
			index++
		}
	}
	return baseDir
}

func (checker *scriptReferenceChecker) resolvePnpmOptionDir(scriptName string, command string, rawPath string, baseDir string) string {
	resolved := resolveFromBase(baseDir, rawPath)
	if _, inside := relativeInside(checker.root, resolved); !inside {
		checker.addIssue("pnpm_dir_outside_root", "Package script uses a pnpm working directory outside the project root.", map[string]any{
			"scriptName": scriptName,
			"command":    command,
			"path":       rawPath,
		})
		return baseDir
	}
	return resolved
}

func (checker *scriptReferenceChecker) filteredPnpmExecBaseDir(words []string, startIndex int, endIndex int, fallbackBaseDir string) string {
	matches := map[string]struct{}{}
	for _, value := range pnpmFilterValues(words, startIndex, endIndex) {
		normalized := normalizeScriptPath(value)
		if packageDir, ok := packageDirFilterValue(normalized); ok {
			if baseDir, ok := checker.workspacePackageBaseDirsByDir[packageDir]; ok {
				matches[baseDir] = struct{}{}
				continue
			}
		}
		if baseDir, ok := checker.workspacePackageBaseDirsByName[normalized]; ok {
			matches[baseDir] = struct{}{}
		}
	}
	if len(matches) == 1 {
		for baseDir := range matches {
			return baseDir
		}
	}
	return fallbackBaseDir
}

func (checker *scriptReferenceChecker) packageScriptScopeForBaseDir(baseDir string) scriptReferencePackageScope {
	if packageInfo, ok := checker.workspacePackageInfoByBaseDir[filepath.Clean(baseDir)]; ok {
		info := packageInfo
		return scriptReferencePackageScope{kind: "package", packageInfo: &info}
	}
	return scriptReferencePackageScope{kind: "root"}
}

func (checker *scriptReferenceChecker) addIssue(code string, message string, details map[string]any) {
	issue := Issue{
		"code":    code,
		"message": message,
	}
	for key, value := range details {
		issue[key] = value
	}
	checker.issues = append(checker.issues, issue)
}

type pnpmOperand struct {
	word  string
	index int
}

func nextPnpmOperand(words []string, startIndex int) (pnpmOperand, bool) {
	for index := startIndex; index < len(words); index++ {
		word := words[index]
		if isCommandSeparator(word) {
			return pnpmOperand{}, false
		}
		if word == "--" {
			continue
		}
		if strings.HasPrefix(word, "-") {
			if pnpmOptionConsumesValue(word) && index+1 < len(words) && !strings.HasPrefix(words[index+1], "-") {
				index++
			}
			continue
		}
		return pnpmOperand{word: word, index: index}, true
	}
	return pnpmOperand{}, false
}

func pnpmStartIndices(words []string) []int {
	starts := []int{}
	for index := 0; index < len(words); index++ {
		if isExecutable(words[index], "corepack") && index+1 < len(words) && isExecutable(words[index+1], "pnpm") {
			starts = append(starts, index+2)
			index++
			continue
		}
		if isExecutable(words[index], "pnpm") {
			starts = append(starts, index+1)
		}
	}
	return starts
}

func pnpmUsesWorkspaceScope(words []string, startIndex int, endIndex int) bool {
	for index := startIndex; index < endIndex; index++ {
		word := words[index]
		if isCommandSeparator(word) {
			return false
		}
		if pnpmOptionTargetsWorkspace(word) {
			return true
		}
		if strings.HasPrefix(word, "-") && pnpmOptionConsumesValue(word) && index+1 < endIndex && !strings.HasPrefix(words[index+1], "-") {
			index++
		}
	}
	return false
}

func pnpmFilterValues(words []string, startIndex int, endIndex int) []string {
	values := []string{}
	for index := startIndex; index < endIndex; index++ {
		word := words[index]
		if isCommandSeparator(word) {
			break
		}
		lower := strings.ToLower(word)
		if strings.HasPrefix(lower, "--filter=") {
			values = append(values, word[strings.Index(word, "=")+1:])
			continue
		}
		if (lower == "--filter" || lower == "-f") && index+1 < endIndex {
			values = append(values, words[index+1])
			index++
			continue
		}
		if strings.HasPrefix(word, "-") && pnpmOptionConsumesValue(word) && index+1 < endIndex && !strings.HasPrefix(words[index+1], "-") {
			index++
		}
	}
	return values
}

func shellWords(command string) []string {
	words := []string{}
	var builder strings.Builder
	var quote rune
	for _, char := range command {
		if quote != 0 {
			if char == quote {
				quote = 0
			} else {
				builder.WriteRune(char)
			}
			continue
		}
		if char == '"' || char == '\'' {
			quote = char
			continue
		}
		if unicode.IsSpace(char) {
			if builder.Len() > 0 {
				words = append(words, builder.String())
				builder.Reset()
			}
			continue
		}
		builder.WriteRune(char)
	}
	if builder.Len() > 0 {
		words = append(words, builder.String())
	}
	return words
}

func commandSegments(words []string) [][]string {
	segments := [][]string{}
	current := []string{}
	for _, word := range words {
		if isCommandSeparator(word) {
			if len(current) > 0 {
				segments = append(segments, current)
				current = []string{}
			}
			continue
		}
		current = append(current, word)
	}
	if len(current) > 0 {
		segments = append(segments, current)
	}
	return segments
}

func normalizeScriptPath(path string) string {
	normalized := strings.ReplaceAll(path, `\`, "/")
	for strings.HasPrefix(normalized, "./") {
		normalized = strings.TrimPrefix(normalized, "./")
	}
	return normalized
}

func isGeneratedOrGlob(path string) bool {
	normalized := normalizeScriptPath(path)
	return strings.Contains(normalized, "*") || strings.Contains(normalized, "/dist/")
}

func shouldCheckNodePath(path string) bool {
	normalized := normalizeScriptPath(path)
	return !isGeneratedOrGlob(normalized) && (strings.HasPrefix(normalized, "scripts/") || strings.HasSuffix(normalized, ".mjs"))
}

func shouldCheckPowerShellPath(path string) bool {
	normalized := normalizeScriptPath(path)
	return !isGeneratedOrGlob(normalized) && (strings.HasPrefix(normalized, "scripts/") || strings.HasSuffix(normalized, ".ps1"))
}

func shouldCheckCommandPath(path string) bool {
	normalized := normalizeScriptPath(path)
	lower := strings.ToLower(normalized)
	return !isGeneratedOrGlob(normalized) && (strings.HasPrefix(normalized, "scripts/") || strings.HasSuffix(lower, ".cmd") || strings.HasSuffix(lower, ".bat") || strings.HasSuffix(lower, ".ps1"))
}

func executableName(word string) string {
	normalized := normalizeScriptPath(word)
	parts := strings.Split(normalized, "/")
	name := strings.ToLower(parts[len(parts)-1])
	for _, suffix := range []string{".cmd", ".exe", ".ps1"} {
		name = strings.TrimSuffix(name, suffix)
	}
	return name
}

func isExecutable(word string, name string) bool {
	return executableName(word) == name
}

func isCommandSeparator(word string) bool {
	return word == "&&" || word == "||" || word == ";"
}

func pnpmOptionConsumesValue(word string) bool {
	lower := strings.ToLower(word)
	if strings.Contains(lower, "=") {
		return false
	}
	_, ok := pnpmOptionsWithValue[lower]
	return ok
}

func pnpmOptionTargetsWorkspace(word string) bool {
	lower := strings.ToLower(word)
	return lower == "-r" || lower == "--recursive" || lower == "-f" || lower == "--filter" || strings.HasPrefix(lower, "--filter=")
}

func packageDirFilterValue(normalized string) (string, bool) {
	if !strings.HasPrefix(normalized, "packages/") {
		return "", false
	}
	rest := strings.TrimPrefix(normalized, "packages/")
	if rest == "" || strings.Contains(rest, "/") {
		return "", false
	}
	if strings.ContainsAny(rest, "*.[\\]{}()") {
		return "", false
	}
	return rest, true
}

func resolveFromBase(baseDir string, path string) string {
	if filepath.IsAbs(path) {
		return filepath.Clean(filepath.FromSlash(path))
	}
	return filepath.Clean(filepath.Join(baseDir, filepath.FromSlash(path)))
}

func relativeInside(root string, path string) (string, bool) {
	relativePath, err := filepath.Rel(root, path)
	if err != nil {
		return normalizeScriptPath(path), false
	}
	normalized := normalizeScriptPath(relativePath)
	return normalized, !(normalized == ".." || strings.HasPrefix(normalized, "../") || filepath.IsAbs(relativePath))
}

func relativeBase(root string, baseDir string) string {
	relativePath, inside := relativeInside(root, baseDir)
	if !inside || relativePath == "." {
		return "."
	}
	return relativePath
}

func stringSetFromSlice(values []string) map[string]struct{} {
	result := map[string]struct{}{}
	for _, value := range values {
		result[strings.ToLower(value)] = struct{}{}
	}
	return result
}

func indexOfEqualFold(words []string, value string) int {
	for index, word := range words {
		if strings.EqualFold(word, value) {
			return index
		}
	}
	return -1
}

func indexOfPowerShellCommand(words []string) int {
	for index, word := range words {
		if strings.EqualFold(word, "-command") || strings.EqualFold(word, "-c") {
			return index
		}
	}
	return -1
}
