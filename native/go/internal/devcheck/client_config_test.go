package devcheck

import (
	"encoding/json"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/domidoremi/windows-control-mcp/native-go/internal/cliententry"
)

func TestClientConfigCheckContract(t *testing.T) {
	tests := []struct {
		name   string
		setup  func(t *testing.T, root string, serverPath string) ClientConfigOptions
		wantOK bool
		want   []string
		status string
		verify func(t *testing.T, result map[string]any)
	}{
		{
			name: "configured claude json client passes",
			setup: func(t *testing.T, root string, serverPath string) ClientConfigOptions {
				configPath := filepath.Join(root, "claude_desktop_config.json")
				command, args := expectedClientConfigEntry(t, root)
				writeClientConfigJSON(t, configPath, command, args, "desktop-auto")
				return ClientConfigOptions{Root: root, ConfigPath: configPath, EntrypointPath: serverPath, Strict: true}
			},
			wantOK: true,
			status: "configured",
			verify: func(t *testing.T, result map[string]any) {
				if result["hasWindowsControlMcp"] != true {
					t.Fatalf("hasWindowsControlMcp = %#v, want true", result["hasWindowsControlMcp"])
				}
				if result["runtime"] != "native-go" {
					t.Fatalf("runtime = %#v, want native-go", result["runtime"])
				}
			},
		},
		{
			name: "custom json target keeps custom target metadata",
			setup: func(t *testing.T, root string, serverPath string) ClientConfigOptions {
				configPath := filepath.Join(root, "custom", "mcp.json")
				command, args := expectedClientConfigEntry(t, root)
				writeClientConfigJSON(t, configPath, command, args, "system-auto")
				return ClientConfigOptions{Root: root, ConfigPath: configPath, ServerPath: serverPath, ExpectedProfile: "system-auto"}
			},
			wantOK: true,
			status: "configured",
			verify: func(t *testing.T, result map[string]any) {
				target := result["clientTarget"].(map[string]any)
				if target["client"] != "custom-mcpServers-json" {
					t.Fatalf("clientTarget.client = %#v, want custom-mcpServers-json", target["client"])
				}
				if target["configFormat"] != "mcpServers-json" {
					t.Fatalf("clientTarget.configFormat = %#v, want mcpServers-json", target["configFormat"])
				}
			},
		},
		{
			name: "codex toml client target passes",
			setup: func(t *testing.T, root string, serverPath string) ClientConfigOptions {
				configPath := filepath.Join(root, ".codex", "config.toml")
				command, args := expectedClientConfigEntry(t, root)
				writeClientConfigTOML(t, configPath, command, args, "input-auto")
				return ClientConfigOptions{Root: root, Client: "codex", ConfigPath: configPath, ServerPath: serverPath, ExpectedProfile: "input-auto"}
			},
			wantOK: true,
			status: "configured",
			verify: func(t *testing.T, result map[string]any) {
				target := result["clientTarget"].(map[string]any)
				if target["client"] != "codex" {
					t.Fatalf("clientTarget.client = %#v, want codex", target["client"])
				}
				if target["configFormat"] != "codex-toml" {
					t.Fatalf("clientTarget.configFormat = %#v, want codex-toml", target["configFormat"])
				}
			},
		},
		{
			name: "legacy full-auto profile normalizes to dev-auto",
			setup: func(t *testing.T, root string, serverPath string) ClientConfigOptions {
				configPath := filepath.Join(root, "claude_desktop_config.json")
				command, args := expectedClientConfigEntry(t, root)
				writeClientConfigJSON(t, configPath, command, args, "full-auto")
				return ClientConfigOptions{Root: root, ConfigPath: configPath, ServerPath: serverPath, ExpectedProfile: "dev-auto"}
			},
			wantOK: true,
			status: "configured",
			verify: func(t *testing.T, result map[string]any) {
				if result["automationProfile"] != "dev-auto" {
					t.Fatalf("automationProfile = %#v, want dev-auto", result["automationProfile"])
				}
				if result["trustedFullAuto"] != true {
					t.Fatalf("trustedFullAuto = %#v, want true", result["trustedFullAuto"])
				}
			},
		},
		{
			name: "invalid entry reports entry-invalid",
			setup: func(t *testing.T, root string, serverPath string) ClientConfigOptions {
				configPath := filepath.Join(root, "claude_desktop_config.json")
				writeClientConfigJSON(t, configPath, filepath.Join(root, "old-server.cmd"), []string{"server.js"}, "manual")
				return ClientConfigOptions{Root: root, ConfigPath: configPath, ServerPath: serverPath}
			},
			want:   []string{"command_mismatch", "server_path_mismatch", "profile_invalid"},
			status: "entry-invalid",
		},
		{
			name: "invalid Go entrypoint reports server-entry-invalid",
			setup: func(t *testing.T, root string, serverPath string) ClientConfigOptions {
				writeText(t, serverPath, "package main\n")
				configPath := filepath.Join(root, "claude_desktop_config.json")
				command, args := expectedClientConfigEntry(t, root)
				writeClientConfigJSON(t, configPath, command, args, "desktop-auto")
				return ClientConfigOptions{Root: root, ConfigPath: configPath, ServerPath: serverPath}
			},
			want:   []string{"server_entry_invalid"},
			status: "server-entry-invalid",
		},
		{
			name: "missing config reports missing-config",
			setup: func(t *testing.T, root string, serverPath string) ClientConfigOptions {
				return ClientConfigOptions{Root: root, ConfigPath: filepath.Join(root, "missing.json"), ServerPath: serverPath}
			},
			want:   []string{"config_missing"},
			status: "missing-config",
		},
		{
			name: "parse error reports parse-error",
			setup: func(t *testing.T, root string, serverPath string) ClientConfigOptions {
				configPath := filepath.Join(root, "claude_desktop_config.json")
				writeText(t, configPath, "{")
				return ClientConfigOptions{Root: root, ConfigPath: configPath, ServerPath: serverPath}
			},
			want:   []string{"config_parse_failed"},
			status: "parse-error",
		},
		{
			name: "missing entry reports missing-entry",
			setup: func(t *testing.T, root string, serverPath string) ClientConfigOptions {
				configPath := filepath.Join(root, "claude_desktop_config.json")
				writeJSON(t, configPath, map[string]any{"mcpServers": map[string]any{}})
				return ClientConfigOptions{Root: root, ConfigPath: configPath, ServerPath: serverPath}
			},
			want:   []string{"entry_missing"},
			status: "missing-entry",
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			root, serverPath := setupClientConfigRepo(t, tt.name)
			options := tt.setup(t, root, serverPath)
			result := runClientConfigCheck(t, options)
			if result["ok"] != tt.wantOK {
				t.Fatalf("ok = %#v, want %v; issues=%#v", result["ok"], tt.wantOK, result["issues"])
			}
			if result["configStatus"] != tt.status {
				t.Fatalf("configStatus = %#v, want %q; issues=%#v", result["configStatus"], tt.status, result["issues"])
			}
			codes := clientConfigIssueCodes(result)
			for _, code := range tt.want {
				if !slices.Contains(codes, code) {
					t.Fatalf("issue codes %v do not include %q; issues=%#v", codes, code, result["issues"])
				}
			}
			if tt.verify != nil {
				tt.verify(t, result)
			}
		})
	}
}

func setupClientConfigRepo(t *testing.T, name string) (string, string) {
	t.Helper()
	root := filepath.Join(t.TempDir(), filesystemSafeName(name))
	writeText(t, filepath.Join(root, "package.json"), "{}\n")
	writeText(t, filepath.Join(root, "pnpm-workspace.yaml"), "packages:\n  - packages/*\n")
	serverPath := filepath.Join(root, "native", "go", "cmd", "windows-control-mcp-native", "main.go")
	writeText(t, serverPath, strings.Join([]string{
		"package main",
		"func main() {",
		"  server := mcpstdio.New(nil, nil, nil)",
		"  _ = server.Serve()",
		"}",
		"",
	}, "\n"))
	return root, serverPath
}

func expectedClientConfigEntry(t *testing.T, root string) (string, []string) {
	t.Helper()
	resolution := cliententry.ResolveGoCommand()
	if resolution.LookupError != "" {
		t.Fatalf("resolve Go command: %s", resolution.LookupError)
	}
	return resolution.Command, cliententry.CommandArgs(filepath.Join(root, "native", "go"))
}

func writeClientConfigJSON(t *testing.T, path string, command string, args []string, profile string) {
	t.Helper()
	writeJSON(t, path, map[string]any{
		"mcpServers": map[string]any{
			"windows-control-mcp": map[string]any{
				"command": command,
				"args":    args,
				"env": map[string]any{
					"WINDOWS_CONTROL_MCP_PROFILE": profile,
				},
			},
		},
	})
}

func writeClientConfigTOML(t *testing.T, path string, command string, args []string, profile string) {
	t.Helper()
	quotedArgs := make([]string, 0, len(args))
	for _, arg := range args {
		quotedArgs = append(quotedArgs, tomlSingleQuote(arg))
	}
	writeText(t, path, strings.Join([]string{
		"[mcp_servers.windows-control-mcp]",
		"command = " + tomlSingleQuote(command),
		"args = [" + strings.Join(quotedArgs, ", ") + "]",
		"",
		"[mcp_servers.windows-control-mcp.env]",
		"WINDOWS_CONTROL_MCP_PROFILE = " + tomlSingleQuote(profile),
		"",
	}, "\n"))
}

func tomlSingleQuote(value string) string {
	return "'" + strings.ReplaceAll(value, "'", "''") + "'"
}

func runClientConfigCheck(t *testing.T, options ClientConfigOptions) map[string]any {
	t.Helper()
	result := CheckClientConfig(options)
	payload, err := json.Marshal(result)
	if err != nil {
		t.Fatalf("client config result must marshal as JSON: %v", err)
	}
	var decoded map[string]any
	if err := json.Unmarshal(payload, &decoded); err != nil {
		t.Fatalf("client config output must unmarshal as JSON: %v", err)
	}
	return decoded
}

func clientConfigIssueCodes(result map[string]any) []string {
	items, _ := result["issues"].([]any)
	codes := make([]string, 0, len(items))
	for _, item := range items {
		issue, _ := item.(map[string]any)
		if code, ok := issue["code"].(string); ok {
			codes = append(codes, code)
		}
	}
	return codes
}
