package devcheck

import (
	"encoding/json"
	"fmt"
	"path/filepath"
	"slices"
	"testing"
)

func TestAgentSessionCheckContract(t *testing.T) {
	tests := []struct {
		name       string
		setup      func(t *testing.T, root string, serverPath string) AgentSessionOptions
		wantOK     bool
		wantStatus string
		want       []string
		verify     func(t *testing.T, result map[string]any)
	}{
		{
			name: "configured Codex session diagnostics reports running process evidence",
			setup: func(t *testing.T, root string, serverPath string) AgentSessionOptions {
				configPath := filepath.Join(root, "codex-config.toml")
				processListPath := filepath.Join(root, "processes-running.json")
				command, args := expectedClientConfigEntry(t, root)
				writeClientConfigTOML(t, configPath, command, args, "dev-auto")
				writeJSON(t, processListPath, []map[string]any{{
					"ProcessId":       1234,
					"ParentProcessId": 1000,
					"ExecutablePath":  command,
					"CommandLine":     directGoCommandLine(command, root),
				}})
				return AgentSessionOptions{Root: root, Client: "codex", ConfigPath: configPath, EntrypointPath: serverPath, ProcessListPath: processListPath, Strict: true}
			},
			wantOK:     true,
			wantStatus: "client-config-ready-runtime-observed",
			verify: func(t *testing.T, result map[string]any) {
				current := result["currentSession"].(map[string]any)
				if current["clientSurfaceVerificationRequired"] != true {
					t.Fatalf("clientSurfaceVerificationRequired = %#v, want true", current["clientSurfaceVerificationRequired"])
				}
				if current["runtimeProcessStatus"] != "running" || validationMatrixInt(current["runtimeProcessCount"]) != 1 {
					t.Fatalf("runtime process evidence mismatch: %#v", current)
				}
				if current["currentSessionToolListInspected"] != false {
					t.Fatalf("currentSessionToolListInspected = %#v, want false", current["currentSessionToolListInspected"])
				}
				if validationMatrixSliceLength(result["warnings"]) != 0 {
					t.Fatalf("warnings = %#v, want empty", result["warnings"])
				}
			},
		},
		{
			name: "client surface tool-list evidence verifies required entry tools",
			setup: func(t *testing.T, root string, serverPath string) AgentSessionOptions {
				configPath := filepath.Join(root, "codex-config-client-surface.toml")
				processListPath := filepath.Join(root, "processes-client-surface.json")
				clientToolListPath := filepath.Join(root, "client-tools-complete.json")
				command, args := expectedClientConfigEntry(t, root)
				writeClientConfigTOML(t, configPath, command, args, "dev-auto")
				writeJSON(t, processListPath, []map[string]any{{
					"ProcessId":       1234,
					"ParentProcessId": 1000,
					"ExecutablePath":  `C:\Users\barna\AppData\Local\Temp\go-build\windows-control-mcp-native.exe`,
					"CommandLine":     `C:\Users\barna\AppData\Local\Temp\go-build\windows-control-mcp-native.exe`,
				}})
				writeJSON(t, clientToolListPath, map[string]any{"tools": []map[string]any{
					{"name": "mcp__windows_control_mcp__health"},
					{"name": "mcp__windows_control_mcp__capabilities_list"},
					{"name": "mcp__windows_control_mcp__provider_health"},
				}})
				return AgentSessionOptions{Root: root, Client: "codex", ConfigPath: configPath, ServerPath: serverPath, ProcessListPath: processListPath, ClientToolListPath: clientToolListPath, Strict: true}
			},
			wantOK:     true,
			wantStatus: "client-config-ready-runtime-observed",
			verify: func(t *testing.T, result map[string]any) {
				current := result["currentSession"].(map[string]any)
				if current["clientSurfaceVerificationRequired"] != false {
					t.Fatalf("clientSurfaceVerificationRequired = %#v, want false", current["clientSurfaceVerificationRequired"])
				}
				if current["currentSessionToolListStatus"] != "client-surface-required-tools-observed" {
					t.Fatalf("currentSessionToolListStatus = %#v", current["currentSessionToolListStatus"])
				}
				if got := validationMatrixStringSlice(current["currentSessionToolListMissingTools"]); len(got) != 0 {
					t.Fatalf("missing tools = %#v, want empty", got)
				}
			},
		},
		{
			name: "client surface tool-list evidence fails when required entry tools are missing",
			setup: func(t *testing.T, root string, serverPath string) AgentSessionOptions {
				configPath := filepath.Join(root, "codex-config-client-surface-missing.toml")
				processListPath := filepath.Join(root, "processes-client-surface-missing.json")
				clientToolListPath := filepath.Join(root, "client-tools-missing.json")
				command, args := expectedClientConfigEntry(t, root)
				writeClientConfigTOML(t, configPath, command, args, "dev-auto")
				writeJSON(t, processListPath, []map[string]any{{
					"ProcessId":       1234,
					"ParentProcessId": 1000,
					"ExecutablePath":  command,
					"CommandLine":     directGoCommandLine(command, root),
				}})
				writeJSON(t, clientToolListPath, []string{"health"})
				return AgentSessionOptions{Root: root, Client: "codex", ConfigPath: configPath, ServerPath: serverPath, ProcessListPath: processListPath, ClientToolListPath: clientToolListPath, Strict: true}
			},
			want:       []string{"client_surface_required_tools_missing"},
			wantStatus: "client-config-ready-runtime-observed",
			verify: func(t *testing.T, result map[string]any) {
				current := result["currentSession"].(map[string]any)
				missing := validationMatrixStringSlice(current["currentSessionToolListMissingTools"])
				for _, tool := range []string{"capabilities.list", "provider.health"} {
					if !slices.Contains(missing, tool) {
						t.Fatalf("missing tools %v do not include %q", missing, tool)
					}
				}
			},
		},
		{
			name: "multiple runtime processes are warnings without failing diagnostics",
			setup: func(t *testing.T, root string, serverPath string) AgentSessionOptions {
				configPath := filepath.Join(root, "codex-config-multiple-running.toml")
				processListPath := filepath.Join(root, "processes-multiple-running.json")
				command, args := expectedClientConfigEntry(t, root)
				writeClientConfigTOML(t, configPath, command, args, "dev-auto")
				writeJSON(t, processListPath, []map[string]any{
					{"ProcessId": 1234, "ParentProcessId": 1000, "ExecutablePath": command, "CommandLine": directGoCommandLine(command, root)},
					{"ProcessId": 5678, "ParentProcessId": 2000, "ExecutablePath": `C:\Users\barna\AppData\Local\Temp\go-build\windows-control-mcp-native.exe`, "CommandLine": `C:\Users\barna\AppData\Local\Temp\go-build\windows-control-mcp-native.exe`},
				})
				return AgentSessionOptions{Root: root, Client: "codex", ConfigPath: configPath, ServerPath: serverPath, ProcessListPath: processListPath, ProcessPreviewLimit: 1, Strict: true}
			},
			wantOK:     true,
			wantStatus: "client-config-ready-multiple-runtime-processes",
			verify: func(t *testing.T, result map[string]any) {
				current := result["currentSession"].(map[string]any)
				if current["runtimeProcessStatus"] != "multiple-running" || validationMatrixInt(current["runtimeProcessCount"]) != 2 {
					t.Fatalf("runtime process evidence mismatch: %#v", current)
				}
				if current["runtimeProcessListTruncated"] != true || validationMatrixSliceLength(current["runtimeProcesses"]) != 1 {
					t.Fatalf("runtime preview evidence mismatch: %#v", current)
				}
				if validationMatrixSliceLength(result["warnings"]) != 1 {
					t.Fatalf("warnings = %#v, want duplicate warning", result["warnings"])
				}
			},
		},
		{
			name: "require-running fails when process is not observed",
			setup: func(t *testing.T, root string, serverPath string) AgentSessionOptions {
				configPath := filepath.Join(root, "codex-config-not-running.toml")
				processListPath := filepath.Join(root, "processes-empty.json")
				command, args := expectedClientConfigEntry(t, root)
				writeClientConfigTOML(t, configPath, command, args, "dev-auto")
				writeText(t, processListPath, "[]")
				return AgentSessionOptions{Root: root, Client: "codex", ConfigPath: configPath, ServerPath: serverPath, ProcessListPath: processListPath, RequireRunning: true}
			},
			want:       []string{"runtime_process_not_observed"},
			wantStatus: "client-config-ready-runtime-not-observed",
		},
		{
			name: "client config failure is surfaced in session diagnostics",
			setup: func(t *testing.T, root string, serverPath string) AgentSessionOptions {
				processListPath := filepath.Join(root, "processes-config-failed.json")
				writeText(t, processListPath, "[]")
				return AgentSessionOptions{Root: root, Client: "codex", ConfigPath: filepath.Join(root, "missing-config.toml"), ServerPath: serverPath, ProcessListPath: processListPath, Strict: true}
			},
			want:       []string{"client_config_not_ready"},
			wantStatus: "client-config-not-ready",
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			root, serverPath := setupClientConfigRepo(t, tt.name)
			options := tt.setup(t, root, serverPath)
			result := runAgentSessionCheckForTest(t, options)
			if result["ok"] != tt.wantOK {
				t.Fatalf("ok = %#v, want %v; issues=%#v", result["ok"], tt.wantOK, result["issues"])
			}
			current := result["currentSession"].(map[string]any)
			if current["sessionReadinessStatus"] != tt.wantStatus {
				t.Fatalf("sessionReadinessStatus = %#v, want %q; result=%#v", current["sessionReadinessStatus"], tt.wantStatus, result)
			}
			codes := validationMatrixIssueCodes(result)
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

func directGoCommandLine(command string, root string) string {
	return fmt.Sprintf(`%q -C %q run ./cmd/windows-control-mcp-native`, command, filepath.Join(root, "native", "go"))
}

func runAgentSessionCheckForTest(t *testing.T, options AgentSessionOptions) map[string]any {
	t.Helper()
	result := CheckAgentSession(options)
	payload, err := json.Marshal(result)
	if err != nil {
		t.Fatalf("agent session result must marshal as JSON: %v", err)
	}
	var decoded map[string]any
	if err := json.Unmarshal(payload, &decoded); err != nil {
		t.Fatalf("agent session output must unmarshal as JSON: %v", err)
	}
	return decoded
}
