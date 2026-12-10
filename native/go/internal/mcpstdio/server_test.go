package mcpstdio

import (
	"encoding/json"
	"testing"

	"github.com/domidoremi/windows-control-mcp/native-go/internal/core"
)

func TestToolsCallValidatesVisibleToolInputSchema(t *testing.T) {
	server := New(core.NewRuntime(core.RuntimeEnv{}), nil, nil)
	response := server.handle(1, "tools/call", map[string]any{
		"name": "target.resolve",
		"arguments": map[string]any{
			"query":         map[string]any{"text": "Save"},
			"evidenceLevel": "debug",
		},
	})

	result, ok := response["result"].(map[string]any)
	if !ok {
		t.Fatalf("missing result: %#v", response)
	}
	if result["isError"] != true {
		t.Fatalf("isError = %v, want true", result["isError"])
	}
	structured, ok := result["structuredContent"].(core.JSONObject)
	if !ok {
		t.Fatalf("missing structuredContent: %#v", result)
	}
	errorObject, ok := structured["error"].(core.JSONObject)
	if !ok {
		t.Fatalf("missing error object: %#v", structured)
	}
	if errorObject["code"] != "validation_failed" {
		t.Fatalf("code = %v, want validation_failed", errorObject["code"])
	}
	if errorObject["nextAction"] != "Fix the reported input path and retry the tool call." {
		t.Fatalf("nextAction = %v", errorObject["nextAction"])
	}
	evidence, ok := structured["evidence"].(core.JSONObject)
	if !ok {
		t.Fatalf("missing evidence: %#v", structured)
	}
	if evidence["validationReason"] != "required" {
		t.Fatalf("validationReason = %v, want required", evidence["validationReason"])
	}
	if evidence["inputPath"] != "$.kind" {
		t.Fatalf("inputPath = %v, want $.kind", evidence["inputPath"])
	}
	if evidence["kind"] != "" {
		t.Fatalf("kind = %v, want empty string", evidence["kind"])
	}
	if evidence["nativeStatus"] != "partial-target-resolver" {
		t.Fatalf("nativeStatus = %v, want partial-target-resolver", evidence["nativeStatus"])
	}

	content, ok := result["content"].([]map[string]any)
	if !ok || len(content) == 0 {
		t.Fatalf("missing content: %#v", result["content"])
	}
	var payload map[string]any
	if err := json.Unmarshal([]byte(content[0]["text"].(string)), &payload); err != nil {
		t.Fatalf("content text must be JSON: %v", err)
	}
	if payload["evidenceLevel"] != "debug" {
		t.Fatalf("payload evidenceLevel = %v, want debug", payload["evidenceLevel"])
	}
}

func TestToolsListUsesRuntimeEnvAndServerVersion(t *testing.T) {
	t.Setenv("WINDOWS_CONTROL_MCP_PROFILE", "manual")
	t.Setenv("WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY", "0")

	server := New(core.NewRuntime(core.RuntimeEnv{
		"WINDOWS_CONTROL_MCP_PROFILE":            "desktop-auto",
		"WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY": "1",
	}), nil, nil)

	initResp := server.handle(1, "initialize", map[string]any{"protocolVersion": "2025-06-18"})
	initResult, _ := initResp["result"].(map[string]any)
	serverInfo, _ := initResult["serverInfo"].(map[string]any)
	if serverInfo["version"] != core.ServerVersion {
		t.Fatalf("serverInfo.version = %v, want %q", serverInfo["version"], core.ServerVersion)
	}

	listResp := server.handle(2, "tools/list", map[string]any{})
	listResult, _ := listResp["result"].(map[string]any)
	tools, _ := listResult["tools"].([]map[string]any)
	names := map[string]bool{}
	for _, tool := range tools {
		if name, ok := tool["name"].(string); ok {
			names[name] = true
		}
	}
	if !names["window.focus"] {
		t.Fatalf("expected desktop-auto tool window.focus in tools/list from runtime env; got %d tools", len(names))
	}
	if !names["audit.query"] {
		t.Fatalf("expected audit.query in tools/list from runtime env; got %d tools", len(names))
	}
}

func TestToolsCallKeepsHiddenToolsBehindCapabilityGate(t *testing.T) {
	server := New(core.NewRuntime(core.RuntimeEnv{}), nil, nil)
	response := server.handle(1, "tools/call", map[string]any{
		"name":      "exec.run",
		"arguments": map[string]any{},
	})

	result, ok := response["result"].(map[string]any)
	if !ok {
		t.Fatalf("missing result: %#v", response)
	}
	structured, ok := result["structuredContent"].(core.JSONObject)
	if !ok {
		t.Fatalf("missing structuredContent: %#v", result)
	}
	errorObject, ok := structured["error"].(core.JSONObject)
	if !ok {
		t.Fatalf("missing error object: %#v", structured)
	}
	if errorObject["code"] != "capability_disabled" {
		t.Fatalf("code = %v, want capability_disabled", errorObject["code"])
	}
}
