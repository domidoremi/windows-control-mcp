package devcheck

import (
	"bytes"
	"fmt"
	"os"
	"path/filepath"
	"sort"
	"strings"
)

const (
	expectedGoModulePath = "github.com/domidoremi/windows-control-mcp/native-go"
	expectedGoVersion    = "1.26.5"
)

var forbiddenLegacyWorkspacePaths = []string{
	"package.json",
	"package-lock.json",
	"npm-shrinkwrap.json",
	"pnpm-lock.yaml",
	"pnpm-workspace.yaml",
	"yarn.lock",
	"bun.lock",
	"bun.lockb",
	"go.work",
	"go.work.sum",
	"tsconfig.base.json",
	"tsconfig.json",
	"node_modules",
	"native/dotnet",
	"native/host",
	"packages",
	"scripts",
}

type Issue map[string]any

type GoModuleSummary struct {
	Path       string `json:"path"`
	ModulePath any    `json:"modulePath"`
	GoVersion  any    `json:"goVersion"`
}

type WorkspaceResult struct {
	OK                      bool                    `json:"ok"`
	ProjectRoot             string                  `json:"projectRoot"`
	Architecture            string                  `json:"architecture"`
	GoModule                GoModuleSummary         `json:"goModule"`
	GoModulePaths           []string                `json:"goModulePaths"`
	NonGoSourcePaths        []string                `json:"nonGoSourcePaths"`
	RuntimeMigrationMarkers []string                `json:"runtimeMigrationMarkers"`
	NativeHandlers          NativeHandlerSummary    `json:"nativeHandlers"`
	ClientEntrypoint        NativeEntrypointSummary `json:"clientEntrypoint"`
	ForbiddenLegacyPaths    []string                `json:"forbiddenLegacyPaths"`
	LegacyPathsPresent      []string                `json:"legacyPathsPresent"`
	IssueCount              int                     `json:"issueCount"`
	Issues                  []Issue                 `json:"issues"`
}

type workspaceChecker struct {
	root   string
	issues []Issue
}

func DefaultRoot() string {
	cwd, err := os.Getwd()
	if err != nil {
		return "."
	}
	if root, ok := findRepoRoot(cwd); ok {
		return root
	}
	return filepath.Clean(filepath.Join(cwd, "..", ".."))
}

func findRepoRoot(start string) (string, bool) {
	current, err := filepath.Abs(start)
	if err != nil {
		current = filepath.Clean(start)
	}
	for {
		if fileExists(filepath.Join(current, "native", "go", "go.mod")) {
			return current, true
		}
		parent := filepath.Dir(current)
		if parent == current {
			return "", false
		}
		current = parent
	}
}

func CheckWorkspace(root string) WorkspaceResult {
	if root == "" {
		root = DefaultRoot()
	}
	if absoluteRoot, err := filepath.Abs(root); err == nil {
		root = absoluteRoot
	}
	checker := &workspaceChecker{root: filepath.Clean(root), issues: []Issue{}}
	return checker.check()
}

func (checker *workspaceChecker) check() WorkspaceResult {
	modulePath := filepath.Join(checker.root, "native", "go", "go.mod")
	module := GoModuleSummary{Path: expectedGoModuleRelativePath, ModulePath: nil, GoVersion: nil}
	if !fileExists(modulePath) {
		checker.addIssue("go_module_missing", "Go module manifest is missing.", map[string]any{"path": module.Path})
	} else {
		parsed, err := readGoModule(modulePath)
		if err != nil {
			checker.addIssue("go_module_parse_failed", "Go module manifest could not be parsed.", map[string]any{
				"path":  module.Path,
				"error": err.Error(),
			})
		} else {
			module.ModulePath = valueOrNil(parsed.ModulePath)
			module.GoVersion = valueOrNil(parsed.GoVersion)
			if parsed.ModulePath != expectedGoModulePath {
				checker.addIssue("go_module_path_mismatch", "Go module path must match the repository module boundary.", map[string]any{
					"expected": expectedGoModulePath,
					"actual":   valueOrNil(parsed.ModulePath),
				})
			}
			if parsed.GoVersion != expectedGoVersion {
				checker.addIssue("go_version_mismatch", "Go module version must match the validated toolchain boundary.", map[string]any{
					"expected": expectedGoVersion,
					"actual":   valueOrNil(parsed.GoVersion),
				})
			}
		}
	}

	legacyPathsPresent := existingRelativePaths(checker.root, forbiddenLegacyWorkspacePaths)
	if len(legacyPathsPresent) > 0 {
		checker.addIssue("legacy_workspace_path_present", "Go-only workspace must not retain legacy workspace metadata or external script surfaces.", map[string]any{
			"paths": legacyPathsPresent,
		})
	}

	workspacePaths, scanErr := collectWorkspaceFiles(checker.root)
	if scanErr != nil {
		checker.addIssue("workspace_scan_failed", "Go-only workspace source scan failed.", map[string]any{"error": scanErr.Error()})
	}
	goModulePaths := filterGoModulePaths(workspacePaths)
	if len(goModulePaths) != 1 || goModulePaths[0] != expectedGoModuleRelativePath {
		checker.addIssue("go_module_boundary_mismatch", "Go-only workspace must contain exactly one Go module boundary.", map[string]any{
			"expected": []string{expectedGoModuleRelativePath},
			"actual":   goModulePaths,
		})
	}
	nonGoSourcePaths := filterForbiddenNonGoSourcePaths(workspacePaths)
	if len(nonGoSourcePaths) > 0 {
		checker.addIssue("non_go_source_present", "Go-only workspace must not contain non-Go implementation or script source.", map[string]any{"paths": nonGoSourcePaths})
	}
	runtimeMigrationMarkers := scanRuntimeMigrationMarkers(checker.root, workspacePaths)
	if len(runtimeMigrationMarkers) > 0 {
		checker.addIssue("runtime_migration_status_present", "Runtime production code must not emit migration-incomplete status markers.", map[string]any{"locations": runtimeMigrationMarkers})
	}
	nativeHandlers := inspectNativeHandlers()
	if len(nativeHandlers.MissingHandlers) > 0 || len(nativeHandlers.UnexpectedHandlers) > 0 {
		checker.addIssue("catalog_handler_mismatch", "Every catalog tool must map to exactly one native Go handler.", map[string]any{
			"missing":    nativeHandlers.MissingHandlers,
			"unexpected": nativeHandlers.UnexpectedHandlers,
		})
	}
	clientEntrypoint := inspectNativeEntrypoint(checker.root)
	if !clientEntrypoint.Valid {
		checker.addIssue("client_entrypoint_invalid", "The MCP client entrypoint must be a runnable native Go stdio server.", map[string]any{
			"path":   clientEntrypoint.Path,
			"exists": clientEntrypoint.Exists,
		})
	}

	return WorkspaceResult{
		OK:                      len(checker.issues) == 0,
		ProjectRoot:             checker.root,
		Architecture:            "go-only",
		GoModule:                module,
		GoModulePaths:           goModulePaths,
		NonGoSourcePaths:        nonGoSourcePaths,
		RuntimeMigrationMarkers: runtimeMigrationMarkers,
		NativeHandlers:          nativeHandlers,
		ClientEntrypoint:        clientEntrypoint,
		ForbiddenLegacyPaths:    append([]string{}, forbiddenLegacyWorkspacePaths...),
		LegacyPathsPresent:      legacyPathsPresent,
		IssueCount:              len(checker.issues),
		Issues:                  checker.issues,
	}
}

type parsedGoModule struct {
	ModulePath string
	GoVersion  string
}

func readGoModule(path string) (parsedGoModule, error) {
	payload, err := os.ReadFile(path)
	if err != nil {
		return parsedGoModule{}, err
	}
	payload = bytes.TrimPrefix(payload, []byte{0xEF, 0xBB, 0xBF})
	result := parsedGoModule{}
	for _, line := range strings.Split(strings.ReplaceAll(string(payload), "\r\n", "\n"), "\n") {
		fields := strings.Fields(line)
		if len(fields) != 2 {
			continue
		}
		switch fields[0] {
		case "module":
			result.ModulePath = fields[1]
		case "go":
			result.GoVersion = fields[1]
		}
	}
	if result.ModulePath == "" || result.GoVersion == "" {
		return parsedGoModule{}, fmt.Errorf("module and go directives are required")
	}
	return result, nil
}

func (checker *workspaceChecker) addIssue(code string, message string, details map[string]any) {
	issue := Issue{"code": code, "message": message}
	for key, value := range details {
		issue[key] = value
	}
	checker.issues = append(checker.issues, issue)
}

func existingRelativePaths(root string, paths []string) []string {
	existing := []string{}
	for _, relativePath := range paths {
		if fileExists(filepath.Join(root, relativePath)) {
			existing = append(existing, filepath.ToSlash(relativePath))
		}
	}
	sort.Strings(existing)
	return existing
}

func readText(path string) (string, error) {
	text, err := os.ReadFile(path)
	if err != nil {
		return "", err
	}
	text = bytes.TrimPrefix(text, []byte{0xEF, 0xBB, 0xBF})
	return string(text), nil
}

func fileExists(path string) bool {
	_, err := os.Stat(path)
	return err == nil
}

func relativeInside(root string, path string) (string, bool) {
	relativePath, err := filepath.Rel(root, path)
	if err != nil {
		return filepath.ToSlash(filepath.Clean(path)), false
	}
	normalized := filepath.ToSlash(filepath.Clean(relativePath))
	return normalized, !(normalized == ".." || strings.HasPrefix(normalized, "../") || filepath.IsAbs(relativePath))
}

func stringField(object map[string]any, field string) string {
	if object == nil {
		return ""
	}
	value, ok := object[field].(string)
	if !ok {
		return ""
	}
	return value
}

func valueOrNil(value string) any {
	if value == "" {
		return nil
	}
	return value
}
