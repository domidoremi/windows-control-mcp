package smoke

import (
	"context"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"

	"github.com/domidoremi/windows-control-mcp/native-go/internal/core"
)

type OptionalEvent struct {
	Step         string `json:"step"`
	Count        int    `json:"count,omitempty"`
	Stdout       string `json:"stdout,omitempty"`
	VisibleTools int    `json:"visibleTools,omitempty"`
	StepsRun     int    `json:"stepsRun,omitempty"`
	ID           string `json:"id,omitempty"`
}

func RunOptional(ctx context.Context, root string, echoCommand string) ([]OptionalEvent, error) {
	runtimeDir, err := os.MkdirTemp("", "wcm-optional-")
	if err != nil {
		return nil, fmt.Errorf("create optional smoke runtime directory: %w", err)
	}
	defer os.RemoveAll(runtimeDir)

	serverPath, cleanupServer, err := BuildNativeServer(ctx, root)
	if err != nil {
		return nil, err
	}
	defer cleanupServer()

	events := []OptionalEvent{}
	if err := withOptionalClient(ctx, serverPath, runtimeDir, "windows-control-mcp-optional-hidden", nil, func(client *MCPClient) error {
		for _, name := range core.HiddenToolNames {
			payload, err := callSmokeTool(client, name, map[string]any{}, true)
			if err != nil {
				return err
			}
			errorObject, err := smokeObject(payload["error"], name+" hidden error")
			if err != nil {
				return err
			}
			if errorObject["code"] != "capability_disabled" {
				return fmt.Errorf("%s hidden error code=%v, want capability_disabled", name, errorObject["code"])
			}
		}
		return nil
	}); err != nil {
		return nil, err
	}
	events = append(events, OptionalEvent{Step: "hidden-capabilities-ok", Count: len(core.HiddenToolNames)})

	if err := withOptionalClient(ctx, serverPath, runtimeDir, "windows-control-mcp-optional-exec", map[string]string{
		"WINDOWS_CONTROL_MCP_ENABLE_EXEC": "1",
	}, func(client *MCPClient) error {
		missingAck, err := callSmokeTool(client, "exec.run", map[string]any{
			"argv":   []string{echoCommand, "echo", "nope"},
			"reason": "optional smoke",
		}, true)
		if err != nil {
			return err
		}
		missingAckError, err := smokeObject(missingAck["error"], "exec.run missing ack error")
		if err != nil {
			return err
		}
		if missingAckError["code"] != "intrusive_ack_required" {
			return fmt.Errorf("exec.run missing ack code=%v, want intrusive_ack_required", missingAckError["code"])
		}

		execPayload, err := callSmokeTool(client, "exec.run", map[string]any{
			"argv":                 []string{echoCommand, "echo", "optional-smoke"},
			"acknowledgeIntrusive": true,
			"reason":               "optional smoke",
			"evidenceLevel":        "debug",
		}, false)
		if err != nil {
			return err
		}
		stdout, err := validateOptionalExec(execPayload, false, "")
		if err != nil {
			return err
		}
		if stdout != "optional-smoke" {
			return fmt.Errorf("exec.run stdout=%q, want optional-smoke", stdout)
		}
		events = append(events, OptionalEvent{Step: "exec-run-ok", Stdout: stdout})
		return nil
	}); err != nil {
		return nil, err
	}

	if err := withOptionalClient(ctx, serverPath, runtimeDir, "windows-control-mcp-optional-full-auto", map[string]string{
		"WINDOWS_CONTROL_MCP_PROFILE": "dev-auto",
	}, func(client *MCPClient) error {
		toolNames, err := client.ListToolNames()
		if err != nil {
			return err
		}
		visible := map[string]bool{}
		for _, name := range toolNames {
			visible[name] = true
		}
		for _, name := range core.HiddenToolNames {
			if !visible[name] {
				return fmt.Errorf("%s must be visible in dev-auto", name)
			}
		}

		execPayload, err := callSmokeTool(client, "exec.run", map[string]any{
			"argv":          []string{echoCommand, "echo", "full-auto-smoke"},
			"evidenceLevel": "debug",
		}, false)
		if err != nil {
			return err
		}
		stdout, err := validateOptionalExec(execPayload, true, "dev-auto")
		if err != nil {
			return err
		}
		if stdout != "full-auto-smoke" {
			return fmt.Errorf("dev-auto exec.run stdout=%q, want full-auto-smoke", stdout)
		}

		workflowPayload, err := callSmokeTool(client, "workflow.run", optionalWorkflowArguments(false), false)
		if err != nil {
			return err
		}
		workflowEvidence, err := smokeObject(workflowPayload["evidence"], "dev-auto workflow evidence")
		if err != nil {
			return err
		}
		workflowData, err := smokeObject(workflowPayload["data"], "dev-auto workflow data")
		if err != nil {
			return err
		}
		stepsRun, err := smokeInt(workflowData["stepsRun"], "dev-auto workflow stepsRun")
		if err != nil {
			return err
		}
		if workflowEvidence["trustedFullAuto"] != true || !smokeNonEmptyString(workflowEvidence["auditPath"]) {
			return fmt.Errorf("dev-auto workflow missing trustedFullAuto or auditPath evidence")
		}
		events = append(events, OptionalEvent{Step: "trusted-full-auto-ok", VisibleTools: len(toolNames), Stdout: stdout, StepsRun: stepsRun})
		return nil
	}); err != nil {
		return nil, err
	}

	if err := withOptionalClient(ctx, serverPath, runtimeDir, "windows-control-mcp-optional-admin", map[string]string{
		"WINDOWS_CONTROL_MCP_ENABLE_ADMIN_REQUEST": "1",
	}, func(client *MCPClient) error {
		payload, err := callSmokeTool(client, "admin.request", map[string]any{
			"action":               "optional smoke request",
			"acknowledgeIntrusive": true,
			"reason":               "optional smoke",
			"evidenceLevel":        "debug",
		}, false)
		if err != nil {
			return err
		}
		evidence, err := smokeObject(payload["evidence"], "admin.request evidence")
		if err != nil {
			return err
		}
		data, err := smokeObject(payload["data"], "admin.request data")
		if err != nil {
			return err
		}
		requestPath, err := smokeString(data["path"], "admin.request path")
		if err != nil {
			return err
		}
		if evidence["noElevationPerformed"] != true {
			return fmt.Errorf("admin.request noElevationPerformed=%v, want true", evidence["noElevationPerformed"])
		}
		requestBytes, err := os.ReadFile(requestPath)
		if err != nil {
			return fmt.Errorf("read admin request: %w", err)
		}
		request := map[string]any{}
		if err := json.Unmarshal(requestBytes, &request); err != nil {
			return fmt.Errorf("decode admin request: %w", err)
		}
		if request["status"] != "pending" || request["brokerRequired"] != true {
			return fmt.Errorf("unexpected admin request status=%v brokerRequired=%v", request["status"], request["brokerRequired"])
		}
		id, err := smokeString(request["id"], "admin request id")
		if err != nil {
			return err
		}
		events = append(events, OptionalEvent{Step: "admin-request-ok", ID: id})
		return nil
	}); err != nil {
		return nil, err
	}

	if err := withOptionalClient(ctx, serverPath, runtimeDir, "windows-control-mcp-optional-workflow", map[string]string{
		"WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW": "1",
	}, func(client *MCPClient) error {
		payload, err := callSmokeTool(client, "workflow.run", optionalWorkflowArguments(true), false)
		if err != nil {
			return err
		}
		data, err := smokeObject(payload["data"], "workflow.run data")
		if err != nil {
			return err
		}
		evidence, err := smokeObject(payload["evidence"], "workflow.run evidence")
		if err != nil {
			return err
		}
		stepsRun, err := smokeInt(data["stepsRun"], "workflow.run stepsRun")
		if err != nil {
			return err
		}
		if stepsRun != 2 || evidence["serial"] != true || !smokeNonEmptyString(evidence["auditPath"]) {
			return fmt.Errorf("unexpected workflow result: stepsRun=%d serial=%v auditPath=%v", stepsRun, evidence["serial"], evidence["auditPath"])
		}
		events = append(events, OptionalEvent{Step: "workflow-run-ok", StepsRun: stepsRun})
		return nil
	}); err != nil {
		return nil, err
	}

	events = append(events, OptionalEvent{Step: "optional-smoke-ok"})
	return events, nil
}

func withOptionalClient(ctx context.Context, serverPath string, runtimeDir string, name string, overrides map[string]string, run func(*MCPClient) error) error {
	env := optionalBaseEnv(runtimeDir)
	for key, value := range overrides {
		env[key] = value
	}
	client, err := StartMCPClient(ctx, serverPath, filepath.Dir(serverPath), mergedProcessEnv(env), name)
	if err != nil {
		return err
	}
	defer client.Close()
	if err := run(client); err != nil {
		return err
	}
	return client.Close()
}

func optionalBaseEnv(runtimeDir string) map[string]string {
	env := map[string]string{
		"WINDOWS_CONTROL_MCP_FULL_AUTO":   "0",
		"WINDOWS_CONTROL_MCP_PROFILE":     "",
		"WINDOWS_CONTROL_MCP_RUNTIME_DIR": runtimeDir,
	}
	for _, tool := range core.ToolCatalog {
		if tool.EnableEnv != "" {
			env[tool.EnableEnv] = "0"
		}
	}
	return env
}

func optionalWorkflowArguments(acknowledge bool) map[string]any {
	arguments := map[string]any{
		"steps": []any{
			map[string]any{"tool": "health", "arguments": map[string]any{}},
			map[string]any{"tool": "capabilities.list", "arguments": map[string]any{}},
		},
		"evidenceLevel": "debug",
	}
	if acknowledge {
		arguments["acknowledgeIntrusive"] = true
		arguments["reason"] = "optional smoke"
	}
	return arguments
}

func validateOptionalExec(payload map[string]any, trustedFullAuto bool, profile string) (string, error) {
	evidence, err := smokeObject(payload["evidence"], "exec.run evidence")
	if err != nil {
		return "", err
	}
	data, err := smokeObject(payload["data"], "exec.run data")
	if err != nil {
		return "", err
	}
	execution, err := smokeObject(data["execution"], "exec.run data.execution")
	if err != nil {
		return "", err
	}
	if evidence["argvOnly"] != true || !smokeNonEmptyString(evidence["auditPath"]) || execution["shell"] != false {
		return "", fmt.Errorf("exec.run missing argv-only, auditPath, or shell=false evidence")
	}
	if trustedFullAuto && (evidence["trustedFullAuto"] != true || evidence["automationProfile"] != profile) {
		return "", fmt.Errorf("exec.run trusted full-auto evidence mismatch")
	}
	stdout, ok := execution["stdout"].(string)
	if !ok {
		return "", fmt.Errorf("exec.run stdout must be a string")
	}
	return strings.TrimSpace(stdout), nil
}

func smokeNonEmptyString(value any) bool {
	text, ok := value.(string)
	return ok && strings.TrimSpace(text) != ""
}
