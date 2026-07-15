package cliententry

import (
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
)

const (
	ServerName       = "windows-control-mcp"
	RunPackage       = "./cmd/windows-control-mcp-native"
	entrypointSuffix = "cmd/windows-control-mcp-native/main.go"
)

var requiredEntrypointMarkers = []struct {
	key     string
	pattern string
}{
	{key: "packageMain", pattern: "package main"},
	{key: "mcpStdioServer", pattern: "mcpstdio.New("},
	{key: "stdioServe", pattern: "server.Serve()"},
}

type Paths struct {
	Root           string
	NativeGoDir    string
	EntrypointPath string
}

type GoResolution struct {
	Candidates  []string
	Command     string
	LookupError string
}

func ResolvePaths(root string, entrypointPath string) (Paths, error) {
	if root == "" {
		return Paths{}, fmt.Errorf("repository root is required")
	}
	absoluteRoot, err := filepath.Abs(root)
	if err != nil {
		return Paths{}, fmt.Errorf("resolve repository root: %w", err)
	}
	if entrypointPath == "" {
		entrypointPath = filepath.Join(absoluteRoot, "native", "go", filepath.FromSlash(entrypointSuffix))
	}
	entrypointPath, err = filepath.Abs(entrypointPath)
	if err != nil {
		return Paths{}, fmt.Errorf("resolve native Go entrypoint: %w", err)
	}
	nativeGoDir := filepath.Dir(filepath.Dir(filepath.Dir(entrypointPath)))
	return Paths{
		Root:           filepath.Clean(absoluteRoot),
		NativeGoDir:    filepath.Clean(nativeGoDir),
		EntrypointPath: filepath.Clean(entrypointPath),
	}, nil
}

func ResolveGoCommand() GoResolution {
	path, err := exec.LookPath("go")
	if err != nil {
		return GoResolution{Candidates: []string{}, Command: "go", LookupError: err.Error()}
	}
	absolutePath, absoluteErr := filepath.Abs(path)
	if absoluteErr == nil {
		path = absolutePath
	}
	path = filepath.Clean(path)
	return GoResolution{Candidates: []string{path}, Command: path}
}

func CommandArgs(nativeGoDir string) []string {
	return []string{"-C", filepath.Clean(nativeGoDir), "run", RunPackage}
}

func ArgsMatch(actual []string, expected []string) bool {
	if len(actual) != len(expected) {
		return false
	}
	for index := range expected {
		if index == 1 {
			if NormalizePath(actual[index]) != NormalizePath(expected[index]) {
				return false
			}
			continue
		}
		if actual[index] != expected[index] {
			return false
		}
	}
	return true
}

func InspectEntrypoint(path string, resolution GoResolution) map[string]any {
	missing := make([]string, 0, len(requiredEntrypointMarkers))
	for _, marker := range requiredEntrypointMarkers {
		missing = append(missing, marker.key)
	}
	status := map[string]any{
		"path":                      path,
		"runtime":                   "native-go-source",
		"exists":                    false,
		"isFile":                    false,
		"sizeBytes":                 nil,
		"valid":                     false,
		"missingMarkers":            missing,
		"readError":                 nil,
		"goCommand":                 resolution.Command,
		"goCommandCandidates":       resolution.Candidates,
		"goCommandResolvedFromPath": resolution.LookupError == "",
	}
	info, err := os.Stat(path)
	if err != nil {
		return status
	}
	status["exists"] = true
	status["isFile"] = !info.IsDir()
	if !info.IsDir() {
		status["sizeBytes"] = info.Size()
	}
	if info.IsDir() || info.Size() <= 0 {
		return status
	}
	data, err := os.ReadFile(path)
	if err != nil {
		status["readError"] = err.Error()
		return status
	}
	missing = []string{}
	content := string(data)
	for _, marker := range requiredEntrypointMarkers {
		if !strings.Contains(content, marker.pattern) {
			missing = append(missing, marker.key)
		}
	}
	status["missingMarkers"] = missing
	status["valid"] = len(missing) == 0
	return status
}

func NormalizePath(value string) string {
	return strings.ToLower(strings.ReplaceAll(value, `\`, "/"))
}
