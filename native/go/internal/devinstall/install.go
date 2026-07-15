package devinstall

import (
	"bytes"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"time"

	"github.com/domidoremi/windows-control-mcp/native-go/internal/cliententry"
)

const ServerName = cliententry.ServerName

var allowedProfiles = map[string]bool{
	"desktop-auto": true,
	"input-auto":   true,
	"system-auto":  true,
	"dev-auto":     true,
}

type InstallOptions struct {
	Root           string
	Apply          bool
	Profile        string
	ConfigPath     string
	EntrypointPath string
	ServerPath     string
	BackupDir      string
}

type UninstallOptions struct {
	Root       string
	Apply      bool
	ConfigPath string
	BackupDir  string
}

func Install(options InstallOptions) (map[string]any, error) {
	entrypointPath := options.EntrypointPath
	if entrypointPath == "" {
		entrypointPath = options.ServerPath
	}
	paths, err := resolveInstallPaths(options.Root, options.ConfigPath, entrypointPath, options.BackupDir)
	if err != nil {
		return nil, err
	}
	profile := options.Profile
	if profile == "" {
		profile = "desktop-auto"
	}
	if !allowedProfiles[profile] {
		return nil, fmt.Errorf("unsupported automation profile %q", profile)
	}
	goResolution := cliententry.ResolveGoCommand()
	if goResolution.LookupError != "" {
		return nil, fmt.Errorf("resolve Go command from PATH: %s", goResolution.LookupError)
	}

	clientTarget := ClientTarget(paths.configPath)
	if clientTarget["configFormat"] != "mcpServers-json" {
		return nil, fmt.Errorf("install-client writes mcpServers JSON only; Codex uses TOML at %s; update [mcp_servers.windows-control-mcp] manually, then restart Codex or start a new Codex session", paths.configPath)
	}
	serverEntry := cliententry.InspectEntrypoint(paths.entrypointPath, goResolution)
	if serverEntry["exists"] != true {
		return nil, fmt.Errorf("native Go MCP entrypoint is missing; restore native/go/cmd/windows-control-mcp-native/main.go")
	}
	if serverEntry["valid"] != true {
		missing := strings.Join(anyStringSlice(serverEntry["missingMarkers"]), ", ")
		if missing == "" {
			missing = "none"
		}
		return nil, fmt.Errorf("native Go MCP entrypoint is not a runnable stdio server; missing markers: %s; restore native/go/cmd/windows-control-mcp-native/main.go", missing)
	}

	args := cliententry.CommandArgs(paths.nativeGoDir)
	entry := map[string]any{
		"command": goResolution.Command,
		"args":    args,
		"env": map[string]any{
			"WINDOWS_CONTROL_MCP_PROFILE": profile,
		},
	}
	template := map[string]any{
		"mcpServers": map[string]any{ServerName: entry},
	}
	base := map[string]any{
		"ok":           true,
		"configPath":   paths.configPath,
		"clientTarget": clientTarget,
		"serverPath":   paths.entrypointPath,
		"entryPath":    paths.entrypointPath,
		"nativeGoDir":  paths.nativeGoDir,
		"serverEntry":  serverEntry,
		"runtime":      "native-go",
		"command":      goResolution.Command,
		"args":         args,
		"goCommand":    goResolution.Command,
		"profile":      profile,
	}
	if !options.Apply {
		base["dryRun"] = true
		base["message"] = "No client config was modified. Re-run with --apply to write the mcpServers JSON client config."
		base["template"] = template
		return base, nil
	}

	config := map[string]any{}
	if fileExists(paths.configPath) {
		if err := os.MkdirAll(paths.backupDir, 0o755); err != nil {
			return nil, fmt.Errorf("create client config backup directory: %w", err)
		}
		if _, err := backupConfig(paths.configPath, paths.backupDir, "claude_desktop_config"); err != nil {
			return nil, err
		}
		config, err = readJSONObject(paths.configPath)
		if err != nil {
			return nil, fmt.Errorf("read existing client config: %w", err)
		}
	}
	mcpServers, ok := config["mcpServers"].(map[string]any)
	if !ok || mcpServers == nil {
		mcpServers = map[string]any{}
		config["mcpServers"] = mcpServers
	}
	mcpServers[ServerName] = entry
	if err := writeJSONObject(paths.configPath, config); err != nil {
		return nil, fmt.Errorf("write client config: %w", err)
	}
	base["dryRun"] = false
	base["backupDir"] = paths.backupDir
	return base, nil
}

func Uninstall(options UninstallOptions) (map[string]any, error) {
	paths, err := resolveInstallPaths(options.Root, options.ConfigPath, "", options.BackupDir)
	if err != nil {
		return nil, err
	}
	if !fileExists(paths.configPath) {
		return map[string]any{
			"ok":         true,
			"changed":    false,
			"message":    "Config file does not exist.",
			"configPath": paths.configPath,
		}, nil
	}
	config, err := readJSONObject(paths.configPath)
	if err != nil {
		return nil, fmt.Errorf("read client config: %w", err)
	}
	mcpServers, _ := config["mcpServers"].(map[string]any)
	_, hasEntry := mcpServers[ServerName]
	if !options.Apply {
		return map[string]any{
			"ok":          true,
			"dryRun":      true,
			"wouldRemove": hasEntry,
			"message":     "No client config was modified. Re-run with --apply to remove windows-control-mcp.",
			"configPath":  paths.configPath,
		}, nil
	}
	if hasEntry {
		if err := os.MkdirAll(paths.backupDir, 0o755); err != nil {
			return nil, fmt.Errorf("create client config backup directory: %w", err)
		}
		if _, err := backupConfig(paths.configPath, paths.backupDir, "claude_desktop_config.before-uninstall"); err != nil {
			return nil, err
		}
		delete(mcpServers, ServerName)
		if err := writeJSONObject(paths.configPath, config); err != nil {
			return nil, fmt.Errorf("write client config: %w", err)
		}
	}
	return map[string]any{
		"ok":         true,
		"dryRun":     false,
		"changed":    hasEntry,
		"configPath": paths.configPath,
		"backupDir":  paths.backupDir,
	}, nil
}

func ClientTarget(configPath string) map[string]any {
	defaultClaudePath := filepath.Join(os.Getenv("APPDATA"), "Claude", "claude_desktop_config.json")
	home := os.Getenv("USERPROFILE")
	if home == "" {
		home = os.Getenv("HOME")
	}
	defaultCodexPath := filepath.Join(home, ".codex", "config.toml")
	defaultClaudeSelected := normalizePath(configPath) == normalizePath(defaultClaudePath)
	codexSelected := normalizePath(configPath) == normalizePath(defaultCodexPath) || strings.EqualFold(filepath.Ext(configPath), ".toml")
	client := "custom-mcpServers-json"
	format := "mcpServers-json"
	defaultKind := "claude-desktop-config-json"
	defaultSelected := defaultClaudeSelected
	if defaultClaudeSelected {
		client = "claude-desktop"
	}
	if codexSelected {
		client = "codex"
		format = "codex-toml"
		defaultKind = "codex-config-toml"
		defaultSelected = normalizePath(configPath) == normalizePath(defaultCodexPath)
	}
	return map[string]any{
		"client":                  client,
		"configFormat":            format,
		"serverName":              ServerName,
		"defaultConfigPath":       defaultSelected,
		"defaultConfigPathKind":   defaultKind,
		"configPath":              configPath,
		"sessionReloadRequired":   true,
		"currentSessionInspected": false,
	}
}

type installPaths struct {
	root           string
	configPath     string
	nativeGoDir    string
	entrypointPath string
	backupDir      string
}

func resolveInstallPaths(root string, configPath string, entrypointPath string, backupDir string) (installPaths, error) {
	entryPaths, err := cliententry.ResolvePaths(root, entrypointPath)
	if err != nil {
		return installPaths{}, err
	}
	if configPath == "" {
		configPath = filepath.Join(os.Getenv("APPDATA"), "Claude", "claude_desktop_config.json")
	}
	if backupDir == "" {
		backupDir = filepath.Join(entryPaths.Root, "docs", "evidence", "client-config-backups")
	}
	configPath, err = filepath.Abs(configPath)
	if err != nil {
		return installPaths{}, fmt.Errorf("resolve config path: %w", err)
	}
	backupDir, err = filepath.Abs(backupDir)
	if err != nil {
		return installPaths{}, fmt.Errorf("resolve backup directory: %w", err)
	}
	return installPaths{
		root:           entryPaths.Root,
		configPath:     filepath.Clean(configPath),
		nativeGoDir:    entryPaths.NativeGoDir,
		entrypointPath: entryPaths.EntrypointPath,
		backupDir:      filepath.Clean(backupDir),
	}, nil
}

func backupConfig(configPath string, backupDir string, prefix string) (string, error) {
	name := fmt.Sprintf("%s.%s.json", prefix, time.Now().Format("20060102-150405.000000000"))
	destination := filepath.Join(backupDir, name)
	data, err := os.ReadFile(configPath)
	if err != nil {
		return "", fmt.Errorf("read client config backup source: %w", err)
	}
	if err := os.WriteFile(destination, data, 0o600); err != nil {
		return "", fmt.Errorf("write client config backup: %w", err)
	}
	return destination, nil
}

func readJSONObject(path string) (map[string]any, error) {
	data, err := os.ReadFile(path)
	if err != nil {
		return nil, err
	}
	data = bytes.TrimPrefix(data, []byte{0xEF, 0xBB, 0xBF})
	object := map[string]any{}
	if err := json.Unmarshal(data, &object); err != nil {
		return nil, err
	}
	return object, nil
}

func writeJSONObject(path string, value map[string]any) error {
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return err
	}
	data, err := json.MarshalIndent(value, "", "  ")
	if err != nil {
		return err
	}
	data = append(data, '\n')
	return os.WriteFile(path, data, 0o600)
}

func anyStringSlice(value any) []string {
	items, _ := value.([]string)
	if items != nil {
		return items
	}
	values, _ := value.([]any)
	result := make([]string, 0, len(values))
	for _, item := range values {
		if text, ok := item.(string); ok {
			result = append(result, text)
		}
	}
	return result
}

func fileExists(path string) bool {
	info, err := os.Stat(path)
	return err == nil && !info.IsDir()
}

func normalizePath(path string) string {
	return strings.ToLower(strings.ReplaceAll(path, `\`, "/"))
}
