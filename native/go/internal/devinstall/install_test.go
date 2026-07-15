package devinstall

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/domidoremi/windows-control-mcp/native-go/internal/cliententry"
)

func TestInstallDryRunAndApply(t *testing.T) {
	root := t.TempDir()
	configPath := filepath.Join(root, "client", "claude_desktop_config.json")
	serverPath := writeValidEntrypoint(t, root)
	backupDir := filepath.Join(root, "backups")

	dryRun, err := Install(InstallOptions{
		Root:           root,
		ConfigPath:     configPath,
		EntrypointPath: serverPath,
		BackupDir:      backupDir,
	})
	if err != nil {
		t.Fatalf("Install dry-run: %v", err)
	}
	if dryRun["ok"] != true || dryRun["dryRun"] != true {
		t.Fatalf("unexpected dry-run result: %#v", dryRun)
	}
	if dryRun["serverPath"] != serverPath || dryRun["runtime"] != "native-go" {
		t.Fatalf("unexpected server fields: %#v", dryRun)
	}
	clientTarget := objectValue(t, dryRun, "clientTarget")
	if clientTarget["client"] != "custom-mcpServers-json" || clientTarget["configFormat"] != "mcpServers-json" {
		t.Fatalf("unexpected client target: %#v", clientTarget)
	}
	serverEntry := objectValue(t, dryRun, "serverEntry")
	if serverEntry["valid"] != true || len(stringSliceValue(t, serverEntry, "missingMarkers")) != 0 {
		t.Fatalf("unexpected server entry: %#v", serverEntry)
	}
	if _, err := os.Stat(configPath); !os.IsNotExist(err) {
		t.Fatalf("dry-run created config: %v", err)
	}

	writeJSON(t, configPath, map[string]any{
		"retained": true,
		"mcpServers": map[string]any{
			"other": map[string]any{"command": "other.exe"},
		},
	})
	installed, err := Install(InstallOptions{
		Root:       root,
		Apply:      true,
		Profile:    "dev-auto",
		ConfigPath: configPath,
		ServerPath: serverPath,
		BackupDir:  backupDir,
	})
	if err != nil {
		t.Fatalf("Install apply: %v", err)
	}
	if installed["ok"] != true || installed["dryRun"] != false || installed["profile"] != "dev-auto" {
		t.Fatalf("unexpected apply result: %#v", installed)
	}
	config := readJSON(t, configPath)
	if config["retained"] != true {
		t.Fatalf("existing config field was not preserved: %#v", config)
	}
	servers := objectValue(t, config, "mcpServers")
	if _, ok := servers["other"]; !ok {
		t.Fatalf("existing MCP server was not preserved: %#v", servers)
	}
	entry := objectValue(t, servers, ServerName)
	if entry["command"] != installed["goCommand"] || !stringValuesEqual(anySliceValue(t, entry, "args"), cliententry.CommandArgs(filepath.Join(root, "native", "go"))) {
		t.Fatalf("unexpected installed entry: %#v", entry)
	}
	env := objectValue(t, entry, "env")
	if env["WINDOWS_CONTROL_MCP_PROFILE"] != "dev-auto" || len(env) != 1 {
		t.Fatalf("unexpected installed environment: %#v", env)
	}
	backups, err := filepath.Glob(filepath.Join(backupDir, "claude_desktop_config.*.json"))
	if err != nil || len(backups) != 1 {
		t.Fatalf("install backups = %v, err=%v; want one", backups, err)
	}
}

func TestUninstallDryRunApplyAndMissingConfig(t *testing.T) {
	root := t.TempDir()
	configPath := filepath.Join(root, "client.json")
	backupDir := filepath.Join(root, "backups")
	writeJSON(t, configPath, map[string]any{
		"mcpServers": map[string]any{
			ServerName: map[string]any{"command": "launcher.cmd"},
			"other":    map[string]any{"command": "other.exe"},
		},
	})

	dryRun, err := Uninstall(UninstallOptions{Root: root, ConfigPath: configPath, BackupDir: backupDir})
	if err != nil {
		t.Fatalf("Uninstall dry-run: %v", err)
	}
	if dryRun["dryRun"] != true || dryRun["wouldRemove"] != true {
		t.Fatalf("unexpected uninstall dry-run: %#v", dryRun)
	}
	if _, ok := objectValue(t, readJSON(t, configPath), "mcpServers")[ServerName]; !ok {
		t.Fatal("uninstall dry-run modified config")
	}

	applied, err := Uninstall(UninstallOptions{Root: root, Apply: true, ConfigPath: configPath, BackupDir: backupDir})
	if err != nil {
		t.Fatalf("Uninstall apply: %v", err)
	}
	if applied["ok"] != true || applied["changed"] != true || applied["dryRun"] != false {
		t.Fatalf("unexpected uninstall result: %#v", applied)
	}
	servers := objectValue(t, readJSON(t, configPath), "mcpServers")
	if _, ok := servers[ServerName]; ok {
		t.Fatalf("uninstall retained target entry: %#v", servers)
	}
	if _, ok := servers["other"]; !ok {
		t.Fatalf("uninstall removed unrelated entry: %#v", servers)
	}
	backups, err := filepath.Glob(filepath.Join(backupDir, "claude_desktop_config.before-uninstall.*.json"))
	if err != nil || len(backups) != 1 {
		t.Fatalf("uninstall backups = %v, err=%v; want one", backups, err)
	}

	missing, err := Uninstall(UninstallOptions{Root: root, Apply: true, ConfigPath: filepath.Join(root, "missing.json"), BackupDir: backupDir})
	if err != nil {
		t.Fatalf("Uninstall missing config: %v", err)
	}
	if missing["ok"] != true || missing["changed"] != false {
		t.Fatalf("unexpected missing-config result: %#v", missing)
	}
}

func TestInstallRejectsInvalidInputs(t *testing.T) {
	root := t.TempDir()
	validServerPath := writeValidEntrypoint(t, root)
	tomlPath := filepath.Join(root, "config.toml")
	invalidServerPath := filepath.Join(root, "invalid", "native", "go", "cmd", "windows-control-mcp-native", "main.go")
	if err := os.MkdirAll(filepath.Dir(invalidServerPath), 0o755); err != nil {
		t.Fatalf("create invalid entrypoint parent: %v", err)
	}
	if err := os.WriteFile(invalidServerPath, []byte("package main\n"), 0o600); err != nil {
		t.Fatalf("write invalid entrypoint: %v", err)
	}

	tests := []struct {
		name       string
		options    InstallOptions
		wantError  string
		configPath string
	}{
		{
			name:      "invalid profile",
			options:   InstallOptions{Root: root, Profile: "manual", ConfigPath: filepath.Join(root, "invalid-profile.json"), ServerPath: validServerPath},
			wantError: "unsupported automation profile",
		},
		{
			name:       "Codex TOML",
			options:    InstallOptions{Root: root, Apply: true, ConfigPath: tomlPath, ServerPath: validServerPath},
			wantError:  "writes mcpServers JSON only",
			configPath: tomlPath,
		},
		{
			name:       "missing entrypoint",
			options:    InstallOptions{Root: root, Apply: true, ConfigPath: filepath.Join(root, "missing-entrypoint.json"), ServerPath: filepath.Join(root, "missing", "native", "go", "cmd", "windows-control-mcp-native", "main.go")},
			wantError:  "entrypoint is missing",
			configPath: filepath.Join(root, "missing-entrypoint.json"),
		},
		{
			name:       "invalid entrypoint",
			options:    InstallOptions{Root: root, Apply: true, ConfigPath: filepath.Join(root, "invalid-entrypoint.json"), ServerPath: invalidServerPath},
			wantError:  "not a runnable stdio server",
			configPath: filepath.Join(root, "invalid-entrypoint.json"),
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			_, err := Install(tt.options)
			if err == nil || !strings.Contains(err.Error(), tt.wantError) {
				t.Fatalf("Install error = %v, want containing %q", err, tt.wantError)
			}
			if tt.configPath != "" {
				if _, statErr := os.Stat(tt.configPath); !os.IsNotExist(statErr) {
					t.Fatalf("rejected install created config: %v", statErr)
				}
			}
		})
	}
}

func writeValidEntrypoint(t *testing.T, root string) string {
	t.Helper()
	path := filepath.Join(root, "native", "go", "cmd", "windows-control-mcp-native", "main.go")
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatalf("create entrypoint parent: %v", err)
	}
	content := "package main\nfunc main() { server := mcpstdio.New(nil, nil, nil); _ = server.Serve() }\n"
	if err := os.WriteFile(path, []byte(content), 0o700); err != nil {
		t.Fatalf("write valid entrypoint: %v", err)
	}
	return path
}

func stringValuesEqual(actual []any, expected []string) bool {
	if len(actual) != len(expected) {
		return false
	}
	for index, value := range actual {
		if value != expected[index] {
			return false
		}
	}
	return true
}

func writeJSON(t *testing.T, path string, value map[string]any) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatalf("create JSON parent: %v", err)
	}
	data, err := json.Marshal(value)
	if err != nil {
		t.Fatalf("marshal JSON: %v", err)
	}
	if err := os.WriteFile(path, data, 0o600); err != nil {
		t.Fatalf("write JSON: %v", err)
	}
}

func readJSON(t *testing.T, path string) map[string]any {
	t.Helper()
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatalf("read JSON: %v", err)
	}
	value := map[string]any{}
	if err := json.Unmarshal(data, &value); err != nil {
		t.Fatalf("parse JSON: %v", err)
	}
	return value
}

func objectValue(t *testing.T, object map[string]any, key string) map[string]any {
	t.Helper()
	value, ok := object[key].(map[string]any)
	if !ok {
		t.Fatalf("%s = %#v, want object", key, object[key])
	}
	return value
}

func anySliceValue(t *testing.T, object map[string]any, key string) []any {
	t.Helper()
	value, ok := object[key].([]any)
	if !ok {
		t.Fatalf("%s = %#v, want []any", key, object[key])
	}
	return value
}

func stringSliceValue(t *testing.T, object map[string]any, key string) []string {
	t.Helper()
	value, ok := object[key].([]string)
	if !ok {
		t.Fatalf("%s = %#v, want []string", key, object[key])
	}
	return value
}
