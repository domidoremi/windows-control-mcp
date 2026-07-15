package devcheck

import (
	"fmt"
	"go/ast"
	"go/parser"
	"go/token"
	"io/fs"
	"path/filepath"
	"sort"
	"strconv"
	"strings"

	"github.com/domidoremi/windows-control-mcp/native-go/internal/cliententry"
	"github.com/domidoremi/windows-control-mcp/native-go/internal/core"
)

const (
	expectedGoModuleRelativePath = "native/go/go.mod"
	expectedClientEntrypointPath = "native/go/cmd/windows-control-mcp-native/main.go"
)

var forbiddenNonGoSourceExtensions = []string{
	".bat", ".c", ".cc", ".cjs", ".cmd", ".cpp", ".cs", ".csproj", ".cxx",
	".fs", ".fsproj", ".h", ".hpp", ".java", ".js", ".jsx", ".kt", ".kts",
	".mjs", ".ps1", ".psd1", ".psm1", ".py", ".pyw", ".rb", ".rs", ".sh",
	".swift", ".ts", ".tsx", ".vb", ".vbproj",
}

var forbiddenRuntimeMigrationMarkers = []string{
	"not-ported",
	"not ported",
	"@maaxyz/maa-node",
}

type NativeHandlerSummary struct {
	CatalogToolCount   int      `json:"catalogToolCount"`
	HandlerCount       int      `json:"handlerCount"`
	MissingHandlers    []string `json:"missingHandlers"`
	UnexpectedHandlers []string `json:"unexpectedHandlers"`
}

type NativeEntrypointSummary struct {
	Path       string `json:"path"`
	RunPackage string `json:"runPackage"`
	Exists     bool   `json:"exists"`
	Valid      bool   `json:"valid"`
}

func inspectNativeHandlers() NativeHandlerSummary {
	return NativeHandlerSummary{
		CatalogToolCount:   len(core.ToolCatalog),
		HandlerCount:       len(core.NativeToolHandlerNames()),
		MissingHandlers:    core.MissingNativeToolHandlerNames(),
		UnexpectedHandlers: core.UnexpectedNativeToolHandlerNames(),
	}
}

func inspectNativeEntrypoint(root string) NativeEntrypointSummary {
	path := filepath.Join(root, filepath.FromSlash(expectedClientEntrypointPath))
	status := cliententry.InspectEntrypoint(path, cliententry.GoResolution{Candidates: []string{"go"}, Command: "go"})
	exists, _ := status["exists"].(bool)
	valid, _ := status["valid"].(bool)
	return NativeEntrypointSummary{
		Path:       expectedClientEntrypointPath,
		RunPackage: cliententry.RunPackage,
		Exists:     exists,
		Valid:      valid,
	}
}

func filterForbiddenNonGoSourcePaths(paths []string) []string {
	forbidden := map[string]struct{}{}
	for _, extension := range forbiddenNonGoSourceExtensions {
		forbidden[extension] = struct{}{}
	}
	offenders := []string{}
	for _, path := range paths {
		extension := strings.ToLower(filepath.Ext(path))
		if _, blocked := forbidden[extension]; blocked {
			offenders = append(offenders, filepath.ToSlash(path))
		}
	}
	sort.Strings(offenders)
	return offenders
}

func filterGoModulePaths(paths []string) []string {
	modules := []string{}
	for _, path := range paths {
		normalized := filepath.ToSlash(path)
		if strings.EqualFold(filepath.Base(normalized), "go.mod") {
			modules = append(modules, normalized)
		}
	}
	sort.Strings(modules)
	return modules
}

func collectWorkspaceFiles(root string) ([]string, error) {
	paths := []string{}
	err := filepath.WalkDir(root, func(path string, entry fs.DirEntry, walkErr error) error {
		if walkErr != nil {
			return walkErr
		}
		relative, err := filepath.Rel(root, path)
		if err != nil {
			return err
		}
		normalized := filepath.ToSlash(relative)
		if entry.IsDir() {
			if shouldSkipWorkspaceScanDir(normalized) {
				return filepath.SkipDir
			}
			return nil
		}
		paths = append(paths, normalized)
		return nil
	})
	sort.Strings(paths)
	return paths, err
}

func shouldSkipWorkspaceScanDir(path string) bool {
	if path == "." {
		return false
	}
	switch path {
	case ".git", ".codex", "WindowsControlMcp", "docs/evidence":
		return true
	}
	return !strings.Contains(path, "/") && strings.HasPrefix(path, ".tmp-")
}

func scanRuntimeMigrationMarkers(root string, paths []string) []string {
	locations := []string{}
	for _, path := range paths {
		normalized := filepath.ToSlash(path)
		if !strings.HasPrefix(normalized, "native/go/internal/core/") || !strings.HasSuffix(normalized, ".go") || strings.HasSuffix(normalized, "_test.go") {
			continue
		}
		fileSet := token.NewFileSet()
		parsed, err := parser.ParseFile(fileSet, filepath.Join(root, filepath.FromSlash(normalized)), nil, parser.SkipObjectResolution)
		if err != nil {
			continue
		}
		ast.Inspect(parsed, func(node ast.Node) bool {
			literal, ok := node.(*ast.BasicLit)
			if !ok || literal.Kind != token.STRING {
				return true
			}
			value, err := strconv.Unquote(literal.Value)
			if err != nil {
				return true
			}
			lower := strings.ToLower(value)
			for _, marker := range forbiddenRuntimeMigrationMarkers {
				if strings.Contains(lower, marker) {
					line := fileSet.Position(literal.Pos()).Line
					locations = append(locations, fmt.Sprintf("%s:%d:%s", normalized, line, marker))
				}
			}
			return true
		})
	}
	sort.Strings(locations)
	return locations
}
