package devcheck

import (
	"bytes"
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"sort"
	"strings"
)

var (
	expectedTrackedDocs  = []string{"README.ja.md", "README.md", "README.zh-CN.md"}
	requiredIgnoredPaths = []string{
		".env",
		".env.local",
		".codex/config.toml",
		".codex/agents/project-architect.toml",
		"AGENTS.md",
		"WINDOWS_CONTROL_MCP_FUNCTION_SPEC.md",
		"docs/evidence/client-config-backups/claude_desktop_config.example.json",
		"docs/evidence/RECOVERY_EVIDENCE.md",
	}
	privatePackagePublicSurfaceFields      = []string{"main", "types", "bin", "exports", "publishConfig"}
	archivedPackageForbiddenMetadataFields = []string{
		"main",
		"types",
		"bin",
		"exports",
		"publishConfig",
		"files",
		"scripts",
		"dependencies",
		"devDependencies",
		"optionalDependencies",
		"peerDependencies",
	}
	forbiddenPackageFileEntries = map[string]struct{}{
		".":                                    {},
		"./":                                   {},
		"*":                                    {},
		"**":                                   {},
		"src":                                  {},
		"src/":                                 {},
		"test":                                 {},
		"test/":                                {},
		"tests":                                {},
		"tests/":                               {},
		"docs":                                 {},
		"docs/":                                {},
		".codex":                               {},
		".codex/":                              {},
		"AGENTS.md":                            {},
		"WINDOWS_CONTROL_MCP_FUNCTION_SPEC.md": {},
	}
	forbiddenPackageFilePrefixes = []string{
		".codex/",
		"docs/",
		"src/",
		"test/",
		"tests/",
	}
	gitIgnoreLinePattern = regexp.MustCompile(`^(.*):(\d+):(.*)$`)
)

type PublicationResult struct {
	OK                      bool                     `json:"ok"`
	ProjectRoot             string                   `json:"projectRoot"`
	TrackedDocs             []string                 `json:"trackedDocs"`
	ExpectedTrackedDocs     []string                 `json:"expectedTrackedDocs"`
	TrackedInternalPaths    []string                 `json:"trackedInternalPaths"`
	IgnoredPaths            []IgnoreEntry            `json:"ignoredPaths"`
	RequiredIgnoredPaths    []string                 `json:"requiredIgnoredPaths"`
	PackageManifestBoundary []PackageManifestSummary `json:"packageManifestBoundary"`
	IssueCount              int                      `json:"issueCount"`
	Issues                  []Issue                  `json:"issues"`
}

type IgnoreEntry struct {
	Path    string `json:"path"`
	Ignored bool   `json:"ignored"`
	Source  any    `json:"source"`
	Line    any    `json:"line"`
	Pattern any    `json:"pattern"`
}

type RepositorySummary struct {
	Type       any  `json:"type"`
	URL        any  `json:"url"`
	Directory  any  `json:"directory"`
	ValidShape bool `json:"validShape"`
}

type PackageEntrypoint struct {
	Source string `json:"source"`
	Path   string `json:"path"`
}

type PackageEntrypointSource struct {
	Source       string `json:"source"`
	Path         string `json:"path"`
	SourcePath   string `json:"sourcePath"`
	SourceExists bool   `json:"sourceExists"`
}

type RootExportEntrypoints struct {
	Import any `json:"import"`
	Types  any `json:"types"`
}

type BinEntry struct {
	Name  any   `json:"name"`
	Path  any   `json:"path"`
	Valid *bool `json:"valid,omitempty"`
}

type BinManifestSummary struct {
	Shape  string     `json:"shape"`
	Actual []BinEntry `json:"actual"`
}

type PackageManifestSummary struct {
	Path                    string                    `json:"path"`
	Name                    any                       `json:"name"`
	Private                 any                       `json:"private"`
	Type                    any                       `json:"type"`
	Files                   []string                  `json:"files"`
	Entrypoints             []PackageEntrypoint       `json:"entrypoints"`
	EntrypointSources       []PackageEntrypointSource `json:"entrypointSources"`
	Engines                 any                       `json:"engines"`
	Repository              RepositorySummary         `json:"repository"`
	License                 any                       `json:"license"`
	MainEntrypoint          any                       `json:"mainEntrypoint"`
	TypesEntrypoint         any                       `json:"typesEntrypoint"`
	ExpectedTypesEntrypoint any                       `json:"expectedTypesEntrypoint"`
	RootExportEntrypoints   any                       `json:"rootExportEntrypoints"`
	BinManifest             BinManifestSummary        `json:"binManifest"`
	PublishConfig           any                       `json:"publishConfig"`
}

type packageBinCollection struct {
	shape      string
	validShape bool
	entries    []BinEntry
}

type publicationChecker struct {
	root   string
	issues []Issue
}

func CheckPublication(root string) PublicationResult {
	if root == "" {
		root = DefaultRoot()
	}
	absoluteRoot, err := filepath.Abs(root)
	if err == nil {
		root = absoluteRoot
	}
	checker := &publicationChecker{
		root:   filepath.Clean(root),
		issues: []Issue{},
	}
	return checker.check()
}

func (checker *publicationChecker) check() PublicationResult {
	trackedDocs := checker.trackedDocs()
	expectedDocs := append([]string{}, expectedTrackedDocs...)
	sort.Strings(expectedDocs)
	missingDocs := difference(expectedDocs, trackedDocs)
	unexpectedDocs := difference(trackedDocs, expectedDocs)
	if len(missingDocs) > 0 || len(unexpectedDocs) > 0 {
		checker.addIssue("tracked_docs_mismatch", "Tracked Markdown/docs boundary does not match the publication allowlist.", map[string]any{
			"expected":   expectedDocs,
			"actual":     trackedDocs,
			"missing":    missingDocs,
			"unexpected": unexpectedDocs,
		})
	}

	trackedInternalPaths := checker.trackedInternalPaths()
	if len(trackedInternalPaths) > 0 {
		checker.addIssue("internal_paths_tracked", "Internal-only paths must not be tracked by git.", map[string]any{
			"paths": trackedInternalPaths,
		})
	}

	ignoredPaths := checker.ignoredPaths()
	ignoredPathSet := map[string]struct{}{}
	for _, entry := range ignoredPaths {
		ignoredPathSet[entry.Path] = struct{}{}
	}
	unignoredPaths := []string{}
	for _, path := range requiredIgnoredPaths {
		if _, ok := ignoredPathSet[path]; !ok {
			unignoredPaths = append(unignoredPaths, path)
		}
	}
	if len(unignoredPaths) > 0 {
		checker.addIssue("internal_paths_not_ignored", "Required internal-only paths are not ignored by git.", map[string]any{
			"paths": unignoredPaths,
		})
	}

	workspacePackageManifests := checker.discoverWorkspacePackageManifests()
	checker.validateRootPackage()
	packageManifestBoundary := checker.validateWorkspacePackageManifests(workspacePackageManifests)

	return PublicationResult{
		OK:                      len(checker.issues) == 0,
		ProjectRoot:             checker.root,
		TrackedDocs:             trackedDocs,
		ExpectedTrackedDocs:     expectedDocs,
		TrackedInternalPaths:    trackedInternalPaths,
		IgnoredPaths:            ignoredPaths,
		RequiredIgnoredPaths:    append([]string{}, requiredIgnoredPaths...),
		PackageManifestBoundary: packageManifestBoundary,
		IssueCount:              len(checker.issues),
		Issues:                  checker.issues,
	}
}

func (checker *publicationChecker) trackedDocs() []string {
	output := checker.runGitAllowFailure([]string{"ls-files"})
	paths := []string{}
	for _, path := range splitNonEmptyLines(output) {
		if strings.HasPrefix(path, "docs/") || strings.HasSuffix(path, ".md") {
			paths = append(paths, path)
		}
	}
	sort.Strings(paths)
	return paths
}

func (checker *publicationChecker) trackedInternalPaths() []string {
	args := append([]string{"ls-files", "--"}, requiredIgnoredPaths...)
	paths := splitNonEmptyLines(checker.runGitAllowFailure(args))
	sort.Strings(paths)
	return paths
}

func (checker *publicationChecker) ignoredPaths() []IgnoreEntry {
	args := append([]string{"check-ignore", "-v", "--"}, requiredIgnoredPaths...)
	entries := []IgnoreEntry{}
	for _, line := range splitNonEmptyLines(checker.runGitAllowFailure(args)) {
		entries = append(entries, parseIgnoreLine(line))
	}
	return entries
}

func (checker *publicationChecker) runGitAllowFailure(args []string) string {
	command := exec.Command("git", args...)
	command.Dir = checker.root
	output, err := command.CombinedOutput()
	if err != nil {
		if _, ok := err.(*exec.ExitError); ok {
			return string(output)
		}
		checker.addIssue("git_command_failed", "Git command failed while checking publication boundary.", map[string]any{
			"args":  args,
			"error": err.Error(),
		})
	}
	return string(output)
}

func (checker *publicationChecker) discoverWorkspacePackageManifests() []string {
	packagesPath := filepath.Join(checker.root, "packages")
	entries, err := os.ReadDir(packagesPath)
	if err != nil {
		checker.addIssue("workspace_packages_missing", "Workspace packages directory is required for publication boundary checks.", map[string]any{
			"path": "packages",
		})
		return []string{}
	}
	manifests := []string{}
	for _, entry := range entries {
		if entry.IsDir() {
			manifests = append(manifests, fmt.Sprintf("packages/%s/package.json", entry.Name()))
		}
	}
	sort.Strings(manifests)
	return manifests
}

func (checker *publicationChecker) validateRootPackage() {
	rootPackagePath := filepath.Join(checker.root, "package.json")
	if !fileExists(rootPackagePath) {
		checker.addIssue("package_manifest_missing", "Root package manifest is required for publication boundary checks.", map[string]any{
			"path": "package.json",
		})
		return
	}
	rootPackageJSON := checker.readJSON(rootPackagePath)
	if rootPackageJSON == nil {
		return
	}
	if rootPackageJSON["private"] != true {
		checker.addIssue("root_package_not_private", "Workspace root package must remain private.", map[string]any{
			"path":   "package.json",
			"actual": fieldOrNil(rootPackageJSON, "private"),
		})
	}
	rootNodeEngine := nodeEngine(rootPackageJSON)
	if rootNodeEngine != requiredNodeEngine {
		checker.addIssue("root_package_node_engine_mismatch", "Workspace root package must keep the validated Node engine range for publication metadata.", map[string]any{
			"path":     "package.json",
			"expected": requiredNodeEngine,
			"actual":   valueOrNil(rootNodeEngine),
		})
	}
	rootRepository := normalizeRepository(rootPackageJSON["repository"])
	if !rootRepository.ValidShape || rootRepository.Type != "git" || rootRepository.URL == nil || rootRepository.URL == "" {
		checker.addIssue("root_package_repository_invalid", "Workspace root package must declare a git repository metadata source.", map[string]any{
			"path":       "package.json",
			"repository": fieldOrNil(rootPackageJSON, "repository"),
		})
	}
}

func (checker *publicationChecker) validateWorkspacePackageManifests(manifestPaths []string) []PackageManifestSummary {
	packageManifestBoundary := []PackageManifestSummary{}
	for _, manifestPath := range manifestPaths {
		absolutePath := filepath.Join(checker.root, filepath.FromSlash(manifestPath))
		if !fileExists(absolutePath) {
			checker.addIssue("package_manifest_missing", "Workspace package manifest is required for publication boundary checks.", map[string]any{
				"path": manifestPath,
			})
			continue
		}
		manifest := checker.readJSON(absolutePath)
		if manifest == nil {
			continue
		}
		files := stringArrayField(manifest, "files")
		filesNormalized := make([]string, 0, len(files))
		for _, file := range files {
			filesNormalized = append(filesNormalized, normalizePackagePath(file))
		}
		mainEntrypoint := valueOrNil(normalizeOptionalPackagePath(manifest["main"]))
		typesEntrypoint := valueOrNil(normalizeOptionalPackagePath(manifest["types"]))
		expectedTypesEntrypoint := any(nil)
		if main, ok := mainEntrypoint.(string); ok {
			expectedTypesEntrypoint = valueOrNil(expectedTypesEntrypointForMain(main))
		}
		entrypoints := collectPackageEntrypoints(manifest)
		entrypointSources := []PackageEntrypointSource{}
		for _, entrypoint := range entrypoints {
			if isForbiddenPackageEntrypointPath(entrypoint.Path) {
				continue
			}
			source, ok := checker.mapEntrypointToSource(manifestPath, entrypoint)
			if ok {
				entrypointSources = append(entrypointSources, source)
			}
		}
		binManifest := collectPackageBinEntries(manifest)
		summary := PackageManifestSummary{
			Path:                    manifestPath,
			Name:                    fieldOrNil(manifest, "name"),
			Private:                 fieldOrNil(manifest, "private"),
			Type:                    fieldOrNil(manifest, "type"),
			Files:                   filesNormalized,
			Entrypoints:             entrypoints,
			EntrypointSources:       entrypointSources,
			Engines:                 objectOrNil(manifest["engines"]),
			Repository:              normalizeRepository(manifest["repository"]),
			License:                 stringOrNil(manifest["license"]),
			MainEntrypoint:          mainEntrypoint,
			TypesEntrypoint:         typesEntrypoint,
			ExpectedTypesEntrypoint: expectedTypesEntrypoint,
			RootExportEntrypoints:   getRootExportCondition(manifest["exports"]),
			BinManifest: BinManifestSummary{
				Shape:  binManifest.shape,
				Actual: binManifest.entries,
			},
			PublishConfig: fieldOrNil(manifest, "publishConfig"),
		}
		packageManifestBoundary = append(packageManifestBoundary, summary)

		if _, ok := manifest["private"].(bool); !ok {
			checker.addIssue("package_private_flag_missing", "Workspace packages must explicitly declare private true or false.", map[string]any{
				"path": manifestPath,
				"name": fieldOrNil(manifest, "name"),
			})
		}
		if manifest["private"] != true {
			checker.addIssue("package_private_flag_must_be_true", "Archived private package manifests must remain private.", map[string]any{
				"path":   manifestPath,
				"name":   fieldOrNil(manifest, "name"),
				"actual": fieldOrNil(manifest, "private"),
			})
		}
		forbiddenMetadataFields := []string{}
		for _, field := range archivedPackageForbiddenMetadataFields {
			if _, ok := manifest[field]; ok {
				forbiddenMetadataFields = append(forbiddenMetadataFields, field)
			}
		}
		if len(forbiddenMetadataFields) > 0 {
			checker.addIssue("private_package_public_entrypoint_present", "Archived private package manifests must not expose package scripts, dependencies, files, public entrypoints, or publish metadata.", map[string]any{
				"path":                 manifestPath,
				"name":                 fieldOrNil(manifest, "name"),
				"fields":               forbiddenMetadataFields,
				"main":                 fieldOrNil(manifest, "main"),
				"types":                fieldOrNil(manifest, "types"),
				"bin":                  fieldOrNil(manifest, "bin"),
				"exports":              fieldOrNil(manifest, "exports"),
				"publishConfig":        fieldOrNil(manifest, "publishConfig"),
				"files":                fieldOrNil(manifest, "files"),
				"scripts":              fieldOrNil(manifest, "scripts"),
				"dependencies":         fieldOrNil(manifest, "dependencies"),
				"devDependencies":      fieldOrNil(manifest, "devDependencies"),
				"optionalDependencies": fieldOrNil(manifest, "optionalDependencies"),
				"peerDependencies":     fieldOrNil(manifest, "peerDependencies"),
			})
		}
	}
	return packageManifestBoundary
}

func (checker *publicationChecker) readJSON(path string) map[string]any {
	text, err := os.ReadFile(path)
	if err != nil {
		checker.addIssue("package_manifest_parse_failed", "Required package manifest could not be parsed.", map[string]any{
			"path":  path,
			"error": err.Error(),
		})
		return nil
	}
	text = bytes.TrimPrefix(text, []byte{0xEF, 0xBB, 0xBF})
	var value any
	if err := json.Unmarshal(text, &value); err != nil {
		checker.addIssue("package_manifest_parse_failed", "Required package manifest could not be parsed.", map[string]any{
			"path":  path,
			"error": err.Error(),
		})
		return nil
	}
	object, ok := value.(map[string]any)
	if !ok {
		return map[string]any{}
	}
	return object
}

func (checker *publicationChecker) addIssue(code string, message string, details map[string]any) {
	issue := Issue{
		"code":    code,
		"message": message,
	}
	for key, value := range details {
		issue[key] = value
	}
	checker.issues = append(checker.issues, issue)
}

func parseIgnoreLine(line string) IgnoreEntry {
	sourceText, path, _ := strings.Cut(line, "\t")
	match := gitIgnoreLinePattern.FindStringSubmatch(sourceText)
	entry := IgnoreEntry{
		Path:    path,
		Ignored: path != "",
		Source:  nil,
		Line:    nil,
		Pattern: nil,
	}
	if len(match) == 4 {
		entry.Source = match[1]
		entry.Pattern = match[3]
		var lineNumber int
		fmt.Sscanf(match[2], "%d", &lineNumber)
		entry.Line = lineNumber
	}
	return entry
}

func splitNonEmptyLines(text string) []string {
	values := []string{}
	for _, line := range strings.Split(strings.ReplaceAll(text, "\r\n", "\n"), "\n") {
		line = strings.TrimSpace(line)
		if line != "" {
			values = append(values, filepath.ToSlash(line))
		}
	}
	return values
}

func difference(left []string, right []string) []string {
	rightSet := map[string]struct{}{}
	for _, value := range right {
		rightSet[value] = struct{}{}
	}
	values := []string{}
	for _, value := range left {
		if _, ok := rightSet[value]; !ok {
			values = append(values, value)
		}
	}
	return values
}

func normalizePackagePath(value any) string {
	text := fmt.Sprint(value)
	text = strings.ReplaceAll(text, "\\", "/")
	text = strings.TrimPrefix(text, "./")
	for strings.HasSuffix(text, "//") {
		text = strings.TrimSuffix(text, "/")
	}
	if strings.HasSuffix(text, "/") {
		text = strings.TrimRight(text, "/") + "/"
	}
	return text
}

func normalizeOptionalPackagePath(value any) string {
	text, ok := value.(string)
	if !ok || text == "" {
		return ""
	}
	return normalizePackagePath(text)
}

func hasParentTraversalSegment(path string) bool {
	for _, segment := range strings.Split(normalizePackagePath(path), "/") {
		if segment == ".." {
			return true
		}
	}
	return false
}

func isForbiddenPackageEntrypointPath(path string) bool {
	normalized := normalizePackagePath(path)
	_, forbiddenEntry := forbiddenPackageFileEntries[normalized]
	return strings.HasPrefix(normalized, "../") ||
		hasParentTraversalSegment(normalized) ||
		filepath.IsAbs(normalized) ||
		strings.HasPrefix(normalized, "/") ||
		forbiddenEntry ||
		hasAnyPrefix(normalized, forbiddenPackageFilePrefixes)
}

func collectPackageEntrypoints(manifest map[string]any) []PackageEntrypoint {
	entries := []PackageEntrypoint{}
	addPackageEntrypoint(&entries, "main", manifest["main"])
	addPackageEntrypoint(&entries, "types", manifest["types"])
	if bin, ok := manifest["bin"].(string); ok {
		addPackageEntrypoint(&entries, "bin", bin)
	} else if binObject, ok := manifest["bin"].(map[string]any); ok {
		names := sortedKeys(binObject)
		for _, name := range names {
			addPackageEntrypoint(&entries, "bin."+name, binObject[name])
		}
	}
	collectExportEntrypoints(&entries, "exports", manifest["exports"])
	return entries
}

func addPackageEntrypoint(entries *[]PackageEntrypoint, source string, value any) {
	text, ok := value.(string)
	if !ok || text == "" || strings.HasPrefix(text, "#") {
		return
	}
	*entries = append(*entries, PackageEntrypoint{Source: source, Path: normalizePackagePath(text)})
}

func collectExportEntrypoints(entries *[]PackageEntrypoint, source string, value any) {
	switch typed := value.(type) {
	case string:
		addPackageEntrypoint(entries, source, typed)
	case []any:
		for index, item := range typed {
			collectExportEntrypoints(entries, fmt.Sprintf("%s[%d]", source, index), item)
		}
	case map[string]any:
		keys := sortedKeys(typed)
		for _, key := range keys {
			collectExportEntrypoints(entries, source+"."+key, typed[key])
		}
	}
}

func (checker *publicationChecker) mapEntrypointToSource(manifestPath string, entrypoint PackageEntrypoint) (PackageEntrypointSource, bool) {
	normalized := normalizePackagePath(entrypoint.Path)
	if !strings.HasPrefix(normalized, "dist/") {
		return PackageEntrypointSource{}, false
	}
	packageRelativeOutput := strings.TrimPrefix(normalized, "dist/")
	packageRelativeSource := ""
	switch {
	case strings.HasSuffix(packageRelativeOutput, ".d.ts"):
		packageRelativeSource = strings.TrimSuffix(packageRelativeOutput, ".d.ts") + ".ts"
	case strings.HasSuffix(packageRelativeOutput, ".cjs"):
		packageRelativeSource = strings.TrimSuffix(packageRelativeOutput, ".cjs") + ".ts"
	case strings.HasSuffix(packageRelativeOutput, ".js"):
		packageRelativeSource = strings.TrimSuffix(packageRelativeOutput, ".js") + ".ts"
	case strings.HasSuffix(packageRelativeOutput, ".mjs"):
		packageRelativeSource = strings.TrimSuffix(packageRelativeOutput, ".mjs") + ".ts"
	default:
		return PackageEntrypointSource{}, false
	}
	packageDirectory := strings.TrimSuffix(manifestPath, "/package.json")
	sourcePath := normalizePackagePath(packageDirectory + "/" + packageRelativeSource)
	return PackageEntrypointSource{
		Source:       entrypoint.Source,
		Path:         entrypoint.Path,
		SourcePath:   sourcePath,
		SourceExists: fileExists(filepath.Join(checker.root, filepath.FromSlash(sourcePath))),
	}, true
}

func expectedTypesEntrypointForMain(main string) string {
	normalized := normalizePackagePath(main)
	if !strings.HasPrefix(normalized, "dist/") {
		return ""
	}
	for _, extension := range []string{".cjs", ".js", ".mjs"} {
		if strings.HasSuffix(normalized, extension) {
			return strings.TrimSuffix(normalized, extension) + ".d.ts"
		}
	}
	return ""
}

func getRootExportCondition(exportsValue any) any {
	if text, ok := exportsValue.(string); ok {
		return RootExportEntrypoints{Import: normalizePackagePath(text), Types: nil}
	}
	exportsObject, ok := exportsValue.(map[string]any)
	if !ok {
		return nil
	}
	rootExport := exportsObject["."]
	if text, ok := rootExport.(string); ok {
		return RootExportEntrypoints{Import: normalizePackagePath(text), Types: nil}
	}
	if rootObject, ok := rootExport.(map[string]any); ok {
		return RootExportEntrypoints{
			Import: stringPackagePathOrNil(rootObject["import"]),
			Types:  stringPackagePathOrNil(rootObject["types"]),
		}
	}
	if _, ok := exportsObject["import"].(string); ok {
		return RootExportEntrypoints{
			Import: stringPackagePathOrNil(exportsObject["import"]),
			Types:  stringPackagePathOrNil(exportsObject["types"]),
		}
	}
	if _, ok := exportsObject["types"].(string); ok {
		return RootExportEntrypoints{
			Import: stringPackagePathOrNil(exportsObject["import"]),
			Types:  stringPackagePathOrNil(exportsObject["types"]),
		}
	}
	return nil
}

func collectPackageBinEntries(manifest map[string]any) packageBinCollection {
	value, exists := manifest["bin"]
	if !exists {
		return packageBinCollection{shape: "missing", validShape: true, entries: []BinEntry{}}
	}
	if text, ok := value.(string); ok {
		return packageBinCollection{
			shape:      "string",
			validShape: false,
			entries:    []BinEntry{{Name: nil, Path: normalizePackagePath(text)}},
		}
	}
	object, ok := value.(map[string]any)
	if !ok {
		shape := fmt.Sprintf("%T", value)
		if _, array := value.([]any); array {
			shape = "array"
		}
		return packageBinCollection{shape: shape, validShape: false, entries: []BinEntry{}}
	}
	entries := []BinEntry{}
	validShape := true
	for _, name := range sortedKeys(object) {
		text, ok := object[name].(string)
		valid := ok
		if !ok {
			validShape = false
			entries = append(entries, BinEntry{Name: name, Path: nil, Valid: &valid})
			continue
		}
		entries = append(entries, BinEntry{Name: name, Path: normalizePackagePath(text), Valid: &valid})
	}
	return packageBinCollection{shape: "object", validShape: validShape, entries: entries}
}

func normalizeRepository(repository any) RepositorySummary {
	if text, ok := repository.(string); ok {
		return RepositorySummary{Type: nil, URL: text, Directory: nil, ValidShape: false}
	}
	object, ok := repository.(map[string]any)
	if !ok {
		return RepositorySummary{Type: nil, URL: nil, Directory: nil, ValidShape: false}
	}
	return RepositorySummary{
		Type:       stringOrNil(object["type"]),
		URL:        stringOrNil(object["url"]),
		Directory:  stringPackagePathOrNil(object["directory"]),
		ValidShape: true,
	}
}

func stringArrayField(manifest map[string]any, field string) []string {
	array, ok := manifest[field].([]any)
	if !ok {
		return []string{}
	}
	values := []string{}
	for _, item := range array {
		if text, ok := item.(string); ok {
			values = append(values, text)
		}
	}
	return values
}

func stringOrNil(value any) any {
	text, ok := value.(string)
	if !ok {
		return nil
	}
	return text
}

func stringPackagePathOrNil(value any) any {
	text, ok := value.(string)
	if !ok {
		return nil
	}
	return normalizePackagePath(text)
}

func objectOrNil(value any) any {
	if object, ok := value.(map[string]any); ok {
		return object
	}
	return nil
}

func hasAnyPrefix(value string, prefixes []string) bool {
	for _, prefix := range prefixes {
		if strings.HasPrefix(value, prefix) {
			return true
		}
	}
	return false
}

func sortedKeys(object map[string]any) []string {
	keys := make([]string, 0, len(object))
	for key := range object {
		keys = append(keys, key)
	}
	sort.Strings(keys)
	return keys
}
