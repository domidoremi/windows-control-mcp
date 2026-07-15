package devcheck

import (
	"fmt"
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
	legacyWorkspaceRootPaths = map[string]struct{}{
		"package.json":        {},
		"package-lock.json":   {},
		"npm-shrinkwrap.json": {},
		"pnpm-lock.yaml":      {},
		"pnpm-workspace.yaml": {},
		"yarn.lock":           {},
		"bun.lock":            {},
		"bun.lockb":           {},
		"go.work":             {},
		"go.work.sum":         {},
	}
	gitIgnoreLinePattern = regexp.MustCompile(`^(.*):(\d+):(.*)$`)
)

type PublicationResult struct {
	OK                      bool                    `json:"ok"`
	ProjectRoot             string                  `json:"projectRoot"`
	TrackedDocs             []string                `json:"trackedDocs"`
	ExpectedTrackedDocs     []string                `json:"expectedTrackedDocs"`
	TrackedInternalPaths    []string                `json:"trackedInternalPaths"`
	IgnoredPaths            []IgnoreEntry           `json:"ignoredPaths"`
	RequiredIgnoredPaths    []string                `json:"requiredIgnoredPaths"`
	GoModuleBoundary        GoModuleSummary         `json:"goModuleBoundary"`
	GoModulePaths           []string                `json:"goModulePaths"`
	NonGoSourcePaths        []string                `json:"nonGoSourcePaths"`
	RuntimeMigrationMarkers []string                `json:"runtimeMigrationMarkers"`
	NativeHandlers          NativeHandlerSummary    `json:"nativeHandlers"`
	ClientEntrypoint        NativeEntrypointSummary `json:"clientEntrypoint"`
	LegacyWorkspacePaths    []string                `json:"legacyWorkspacePaths"`
	IssueCount              int                     `json:"issueCount"`
	Issues                  []Issue                 `json:"issues"`
}

type IgnoreEntry struct {
	Path    string `json:"path"`
	Ignored bool   `json:"ignored"`
	Source  any    `json:"source"`
	Line    any    `json:"line"`
	Pattern any    `json:"pattern"`
}

type publicationChecker struct {
	root   string
	issues []Issue
}

func CheckPublication(root string) PublicationResult {
	if root == "" {
		root = DefaultRoot()
	}
	if absoluteRoot, err := filepath.Abs(root); err == nil {
		root = absoluteRoot
	}
	checker := &publicationChecker{root: filepath.Clean(root), issues: []Issue{}}
	return checker.check()
}

func (checker *publicationChecker) check() PublicationResult {
	trackedPaths := splitNonEmptyLines(checker.runGitAllowFailure([]string{"ls-files"}))
	trackedDocs := filterTrackedDocs(trackedPaths)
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
		checker.addIssue("internal_paths_tracked", "Internal-only paths must not be tracked by git.", map[string]any{"paths": trackedInternalPaths})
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
		checker.addIssue("internal_paths_not_ignored", "Required internal-only paths are not ignored by git.", map[string]any{"paths": unignoredPaths})
	}

	legacyWorkspacePaths := filterLegacyWorkspacePaths(trackedPaths)
	if len(legacyWorkspacePaths) > 0 {
		checker.addIssue("legacy_workspace_surface_tracked", "Go-only publication boundary must not track legacy workspace metadata.", map[string]any{"paths": legacyWorkspacePaths})
	}
	goModulePaths := filterGoModulePaths(trackedPaths)
	if len(goModulePaths) != 1 || goModulePaths[0] != expectedGoModuleRelativePath {
		checker.addIssue("go_module_boundary_mismatch", "Go-only publication must track exactly one Go module boundary.", map[string]any{
			"expected": []string{expectedGoModuleRelativePath},
			"actual":   goModulePaths,
		})
	}
	nonGoSourcePaths := filterForbiddenNonGoSourcePaths(trackedPaths)
	if len(nonGoSourcePaths) > 0 {
		checker.addIssue("non_go_source_tracked", "Go-only publication must not track non-Go implementation or script source.", map[string]any{"paths": nonGoSourcePaths})
	}
	runtimeMigrationMarkers := scanRuntimeMigrationMarkers(checker.root, trackedPaths)
	if len(runtimeMigrationMarkers) > 0 {
		checker.addIssue("runtime_migration_status_tracked", "Published runtime code must not emit migration-incomplete status markers.", map[string]any{"locations": runtimeMigrationMarkers})
	}
	nativeHandlers := inspectNativeHandlers()
	if len(nativeHandlers.MissingHandlers) > 0 || len(nativeHandlers.UnexpectedHandlers) > 0 {
		checker.addIssue("catalog_handler_mismatch", "Every published catalog tool must map to exactly one native Go handler.", map[string]any{
			"missing":    nativeHandlers.MissingHandlers,
			"unexpected": nativeHandlers.UnexpectedHandlers,
		})
	}
	clientEntrypoint := inspectNativeEntrypoint(checker.root)
	if !containsString(trackedPaths, clientEntrypoint.Path) {
		checker.addIssue("client_entrypoint_not_tracked", "The native Go MCP client entrypoint must be tracked by git.", map[string]any{"path": clientEntrypoint.Path})
	}
	if !clientEntrypoint.Valid {
		checker.addIssue("client_entrypoint_invalid", "The published MCP client entrypoint must be a runnable native Go stdio server.", map[string]any{
			"path":   clientEntrypoint.Path,
			"exists": clientEntrypoint.Exists,
		})
	}

	goModuleBoundary := checker.validateGoModuleBoundary(trackedPaths)
	return PublicationResult{
		OK:                      len(checker.issues) == 0,
		ProjectRoot:             checker.root,
		TrackedDocs:             trackedDocs,
		ExpectedTrackedDocs:     expectedDocs,
		TrackedInternalPaths:    trackedInternalPaths,
		IgnoredPaths:            ignoredPaths,
		RequiredIgnoredPaths:    append([]string{}, requiredIgnoredPaths...),
		GoModuleBoundary:        goModuleBoundary,
		GoModulePaths:           goModulePaths,
		NonGoSourcePaths:        nonGoSourcePaths,
		RuntimeMigrationMarkers: runtimeMigrationMarkers,
		NativeHandlers:          nativeHandlers,
		ClientEntrypoint:        clientEntrypoint,
		LegacyWorkspacePaths:    legacyWorkspacePaths,
		IssueCount:              len(checker.issues),
		Issues:                  checker.issues,
	}
}

func (checker *publicationChecker) validateGoModuleBoundary(trackedPaths []string) GoModuleSummary {
	summary := GoModuleSummary{Path: expectedGoModuleRelativePath, ModulePath: nil, GoVersion: nil}
	if !containsString(trackedPaths, summary.Path) {
		checker.addIssue("go_module_not_tracked", "Go module manifest must be tracked by git.", map[string]any{"path": summary.Path})
	}
	absolutePath := filepath.Join(checker.root, filepath.FromSlash(summary.Path))
	if !fileExists(absolutePath) {
		checker.addIssue("go_module_missing", "Go module manifest is missing from the publication boundary.", map[string]any{"path": summary.Path})
		return summary
	}
	parsed, err := readGoModule(absolutePath)
	if err != nil {
		checker.addIssue("go_module_parse_failed", "Go module manifest could not be parsed for publication.", map[string]any{
			"path":  summary.Path,
			"error": err.Error(),
		})
		return summary
	}
	summary.ModulePath = valueOrNil(parsed.ModulePath)
	summary.GoVersion = valueOrNil(parsed.GoVersion)
	if parsed.ModulePath != expectedGoModulePath {
		checker.addIssue("go_module_path_mismatch", "Published Go module path must match the repository boundary.", map[string]any{
			"expected": expectedGoModulePath,
			"actual":   valueOrNil(parsed.ModulePath),
		})
	}
	if parsed.GoVersion != expectedGoVersion {
		checker.addIssue("go_version_mismatch", "Published Go module version must match the validated toolchain boundary.", map[string]any{
			"expected": expectedGoVersion,
			"actual":   valueOrNil(parsed.GoVersion),
		})
	}
	return summary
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

func (checker *publicationChecker) addIssue(code string, message string, details map[string]any) {
	issue := Issue{"code": code, "message": message}
	for key, value := range details {
		issue[key] = value
	}
	checker.issues = append(checker.issues, issue)
}

func filterTrackedDocs(paths []string) []string {
	docs := []string{}
	for _, path := range paths {
		if strings.HasPrefix(path, "docs/") || strings.HasSuffix(path, ".md") {
			docs = append(docs, path)
		}
	}
	sort.Strings(docs)
	return docs
}

func filterLegacyWorkspacePaths(paths []string) []string {
	legacy := []string{}
	for _, path := range paths {
		_, rootLegacy := legacyWorkspaceRootPaths[path]
		if rootLegacy || strings.HasPrefix(path, "packages/") || strings.HasPrefix(path, "scripts/") || strings.HasPrefix(path, "native/host/") || strings.HasPrefix(path, "native/dotnet/") {
			legacy = append(legacy, path)
		}
	}
	sort.Strings(legacy)
	return legacy
}

func parseIgnoreLine(line string) IgnoreEntry {
	sourceText, path, _ := strings.Cut(line, "\t")
	match := gitIgnoreLinePattern.FindStringSubmatch(sourceText)
	entry := IgnoreEntry{Path: path, Ignored: path != "", Source: nil, Line: nil, Pattern: nil}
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

func containsString(values []string, target string) bool {
	for _, value := range values {
		if value == target {
			return true
		}
	}
	return false
}
