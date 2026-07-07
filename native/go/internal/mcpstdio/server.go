package mcpstdio

import (
	"bufio"
	"encoding/json"
	"fmt"
	"io"

	"github.com/domidoremi/windows-control-mcp/native-go/internal/core"
)

type Server struct {
	runtime *core.Runtime
	in      io.Reader
	out     io.Writer
}

func New(runtime *core.Runtime, in io.Reader, out io.Writer) *Server {
	return &Server{runtime: runtime, in: in, out: out}
}

func (server *Server) Serve() error {
	scanner := bufio.NewScanner(server.in)
	scanner.Buffer(make([]byte, 0, 64*1024), 8*1024*1024)
	encoder := json.NewEncoder(server.out)
	for scanner.Scan() {
		line := scanner.Bytes()
		var request map[string]any
		if err := json.Unmarshal(line, &request); err != nil {
			_ = encoder.Encode(errorResponse(nil, -32700, "Parse error", err.Error()))
			continue
		}
		id, hasID := request["id"]
		method, _ := request["method"].(string)
		if !hasID {
			continue
		}
		response := server.handle(id, method, objectParam(request["params"]))
		if err := encoder.Encode(response); err != nil {
			return err
		}
	}
	return scanner.Err()
}

func (server *Server) handle(id any, method string, params map[string]any) map[string]any {
	switch method {
	case "initialize":
		return successResponse(id, map[string]any{
			"protocolVersion": protocolVersion(params),
			"capabilities": map[string]any{
				"tools": map[string]any{"listChanged": false},
			},
			"serverInfo": map[string]any{
				"name":    "windows-control-mcp-native-go",
				"version": "0.1.0",
			},
		})
	case "ping":
		return successResponse(id, map[string]any{})
	case "tools/list":
		tools := []map[string]any{}
		for _, tool := range core.ListMCPToolDefinitions(core.RuntimeEnvFromOS()) {
			tools = append(tools, toMCPTool(tool))
		}
		return successResponse(id, map[string]any{"tools": tools})
	case "tools/call":
		name, _ := params["name"].(string)
		arguments := objectParam(params["arguments"])
		evidenceLevel, _ := arguments["evidenceLevel"].(string)
		visibleTool := server.visibleTool(name)
		if visibleTool != nil {
			if validationIssue := validateMcpToolArguments(*visibleTool, arguments); validationIssue != nil {
				result := core.ApplyEvidenceLevel(core.Failure(*visibleTool, core.NowMS(), "validation_failed", "MCP tool arguments do not match the published input schema.", "Fix the reported input path and retry the tool call.", validationFailureEvidence(*visibleTool, arguments, validationIssue), false), evidenceLevel, arguments["maxOutputTokens"])
				payload, _ := json.MarshalIndent(result, "", "  ")
				return successResponse(id, map[string]any{
					"isError":           true,
					"structuredContent": result,
					"content": []map[string]any{
						{"type": "text", "text": string(payload)},
					},
				})
			}
		}
		result := server.runtime.RunTool(name, arguments)
		result = core.ApplyEvidenceLevel(result, evidenceLevel, arguments["maxOutputTokens"])
		payload, _ := json.MarshalIndent(result, "", "  ")
		return successResponse(id, map[string]any{
			"isError":           result["ok"] == false,
			"structuredContent": result,
			"content": []map[string]any{
				{"type": "text", "text": string(payload)},
			},
		})
	default:
		return errorResponse(id, -32601, "Method not found", fmt.Sprintf("Unsupported method: %s", method))
	}
}

func (server *Server) visibleTool(name string) *core.ToolDefinition {
	for _, tool := range server.runtime.ListTools() {
		if tool.Name == name {
			next := tool
			return &next
		}
	}
	return nil
}

func toMCPTool(tool core.ToolDefinition) map[string]any {
	readOnly := tool.Risk == core.RiskRead || tool.Risk == core.RiskObserve
	meta := map[string]any{
		"windows-control-mcp/capability":     tool.Capability,
		"windows-control-mcp/provider":       tool.Provider,
		"windows-control-mcp/risk":           string(tool.Risk),
		"windows-control-mcp/defaultVisible": tool.DefaultVisible,
	}
	if tool.EnableEnv != "" {
		meta["windows-control-mcp/enableEnv"] = tool.EnableEnv
	}
	return map[string]any{
		"name":         tool.Name,
		"title":        tool.Title,
		"description":  tool.Description,
		"inputSchema":  tool.InputSchema,
		"outputSchema": toolResultOutputSchema(),
		"_meta":        meta,
		"annotations": map[string]any{
			"readOnlyHint":    readOnly,
			"destructiveHint": !readOnly,
			"idempotentHint":  readOnly,
			"openWorldHint":   tool.Provider != "core",
		},
	}
}

func toolResultOutputSchema() map[string]any {
	outputBudgetRequired := []string{
		"evidenceLevel",
		"payloadBytes",
		"estimatedTokens",
		"estimateMethod",
		"dataIncluded",
		"summaryBytes",
		"evidenceBytes",
		"dataBytes",
		"errorBytes",
		"warningBytes",
		"warningCount",
		"status",
		"recommendedEvidenceLevel",
		"canReduceEvidenceLevel",
		"minimumEvidenceLevelReached",
	}
	return map[string]any{
		"type": "object",
		"properties": map[string]any{
			"ok":            map[string]any{"type": "boolean"},
			"capability":    map[string]any{"type": "string"},
			"provider":      map[string]any{"type": "string"},
			"durationMs":    map[string]any{"type": "number"},
			"traceId":       map[string]any{"type": "string"},
			"stalenessMs":   map[string]any{"type": []string{"number", "null"}},
			"warnings":      map[string]any{"type": "array", "items": map[string]any{"type": "string"}},
			"warningCount":  map[string]any{"type": "number"},
			"evidence":      map[string]any{"type": "object", "additionalProperties": true},
			"evidenceLevel": map[string]any{"type": "string", "enum": []string{"summary", "standard", "debug"}},
			"summary":       map[string]any{"type": "object", "additionalProperties": true},
			"data":          map[string]any{"type": "object", "additionalProperties": true},
			"outputBudget": map[string]any{
				"type": "object",
				"properties": map[string]any{
					"evidenceLevel":               map[string]any{"type": "string", "enum": []string{"summary", "standard", "debug"}},
					"payloadBytes":                map[string]any{"type": "number"},
					"estimatedTokens":             map[string]any{"type": "number"},
					"estimateMethod":              map[string]any{"type": "string", "const": "utf8-json-bytes-div-4"},
					"dataIncluded":                map[string]any{"type": "boolean"},
					"summaryBytes":                map[string]any{"type": "number"},
					"evidenceBytes":               map[string]any{"type": "number"},
					"dataBytes":                   map[string]any{"type": "number"},
					"errorBytes":                  map[string]any{"type": "number"},
					"warningBytes":                map[string]any{"type": "number"},
					"warningCount":                map[string]any{"type": "number"},
					"requestedMaxTokens":          map[string]any{"type": "number"},
					"status":                      map[string]any{"type": "string", "enum": []string{"within-budget", "over-budget", "not-requested"}},
					"recommendedEvidenceLevel":    map[string]any{"type": "string", "enum": []string{"summary", "standard", "debug"}},
					"canReduceEvidenceLevel":      map[string]any{"type": "boolean"},
					"minimumEvidenceLevelReached": map[string]any{"type": "boolean"},
				},
				"required":             outputBudgetRequired,
				"additionalProperties": true,
			},
			"error": map[string]any{
				"type": "object",
				"properties": map[string]any{
					"code":        map[string]any{"type": "string", "enum": core.ToolErrorCodes},
					"message":     map[string]any{"type": "string"},
					"capability":  map[string]any{"type": "string"},
					"provider":    map[string]any{"type": "string"},
					"recoverable": map[string]any{"type": "boolean"},
					"nextAction":  map[string]any{"type": "string"},
				},
				"required":             []string{"code", "recoverable"},
				"additionalProperties": true,
			},
		},
		"required": []string{
			"ok",
			"capability",
			"provider",
			"durationMs",
			"traceId",
			"stalenessMs",
			"warnings",
			"outputBudget",
			"evidence",
			"evidenceLevel",
		},
	}
}

func protocolVersion(params map[string]any) string {
	if value, ok := params["protocolVersion"].(string); ok && value != "" {
		return value
	}
	return "2025-06-18"
}

func successResponse(id any, result map[string]any) map[string]any {
	return map[string]any{"jsonrpc": "2.0", "id": id, "result": result}
}

func errorResponse(id any, code int, message string, data any) map[string]any {
	return map[string]any{
		"jsonrpc": "2.0",
		"id":      id,
		"error": map[string]any{
			"code":    code,
			"message": message,
			"data":    data,
		},
	}
}

func objectParam(value any) map[string]any {
	switch typed := value.(type) {
	case map[string]any:
		return typed
	default:
		return map[string]any{}
	}
}
