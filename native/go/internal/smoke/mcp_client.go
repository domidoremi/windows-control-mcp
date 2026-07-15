package smoke

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"runtime"
	"strings"
	"time"
)

const mcpProtocolVersion = "2025-06-18"

type MCPContent struct {
	Type string `json:"type"`
	Text string `json:"text"`
}

type MCPToolResult struct {
	IsError           bool           `json:"isError"`
	Content           []MCPContent   `json:"content"`
	StructuredContent map[string]any `json:"structuredContent"`
}

type MCPClient struct {
	command *exec.Cmd
	stdin   io.WriteCloser
	decoder *json.Decoder
	encoder *json.Encoder
	stderr  bytes.Buffer
	nextID  int
	timeout time.Duration
	closed  bool
}

type mcpResponse struct {
	JSONRPC string          `json:"jsonrpc"`
	ID      any             `json:"id"`
	Result  json.RawMessage `json:"result"`
	Error   *mcpError       `json:"error"`
}

type mcpError struct {
	Code    int    `json:"code"`
	Message string `json:"message"`
	Data    any    `json:"data"`
}

func BuildNativeServer(ctx context.Context, root string) (string, func(), error) {
	tempDir, err := os.MkdirTemp("", "windows-control-mcp-native-smoke-")
	if err != nil {
		return "", nil, fmt.Errorf("create native smoke directory: %w", err)
	}
	cleanup := func() {
		_ = os.RemoveAll(tempDir)
	}

	binaryName := "windows-control-mcp-native"
	if runtime.GOOS == "windows" {
		binaryName += ".exe"
	}
	binaryPath := filepath.Join(tempDir, binaryName)
	goCommand := strings.TrimSpace(os.Getenv("WINDOWS_CONTROL_MCP_GO_COMMAND"))
	if goCommand == "" {
		goCommand = "go"
	}
	build := exec.CommandContext(ctx, goCommand, "-C", filepath.Join(root, "native", "go"), "build", "-o", binaryPath, "./cmd/windows-control-mcp-native")
	output, err := build.CombinedOutput()
	if err != nil {
		cleanup()
		return "", nil, fmt.Errorf("build native MCP server: %w: %s", err, strings.TrimSpace(string(output)))
	}
	return binaryPath, cleanup, nil
}

func StartMCPClient(ctx context.Context, command string, cwd string, env []string, name string) (*MCPClient, error) {
	process := exec.CommandContext(ctx, command)
	process.Dir = cwd
	process.Env = env
	stdin, err := process.StdinPipe()
	if err != nil {
		return nil, fmt.Errorf("open MCP stdin: %w", err)
	}
	stdout, err := process.StdoutPipe()
	if err != nil {
		_ = stdin.Close()
		return nil, fmt.Errorf("open MCP stdout: %w", err)
	}
	client := &MCPClient{
		command: process,
		stdin:   stdin,
		decoder: json.NewDecoder(stdout),
		encoder: json.NewEncoder(stdin),
		nextID:  1,
		timeout: 30 * time.Second,
	}
	process.Stderr = &client.stderr
	if err := process.Start(); err != nil {
		_ = stdin.Close()
		return nil, fmt.Errorf("start MCP server: %w", err)
	}

	if name == "" {
		name = "windows-control-mcp-go-smoke"
	}
	if _, err := client.request("initialize", map[string]any{
		"protocolVersion": mcpProtocolVersion,
		"capabilities":    map[string]any{},
		"clientInfo": map[string]any{
			"name":    name,
			"version": "0.1.0",
		},
	}); err != nil {
		_ = client.Close()
		return nil, fmt.Errorf("initialize MCP client: %w", err)
	}
	if err := client.notify("notifications/initialized", map[string]any{}); err != nil {
		_ = client.Close()
		return nil, fmt.Errorf("notify MCP initialized: %w", err)
	}
	return client, nil
}

func (client *MCPClient) CallTool(name string, arguments map[string]any) (MCPToolResult, error) {
	result, err := client.request("tools/call", map[string]any{
		"name":      name,
		"arguments": arguments,
	})
	if err != nil {
		return MCPToolResult{}, err
	}
	var toolResult MCPToolResult
	if err := json.Unmarshal(result, &toolResult); err != nil {
		return MCPToolResult{}, fmt.Errorf("decode %s tool result: %w", name, err)
	}
	return toolResult, nil
}

func (client *MCPClient) ListToolNames() ([]string, error) {
	tools, err := client.ListTools()
	if err != nil {
		return nil, err
	}
	names := make([]string, 0, len(tools))
	for _, tool := range tools {
		name, _ := tool["name"].(string)
		names = append(names, name)
	}
	return names, nil
}

func (client *MCPClient) ListTools() ([]map[string]any, error) {
	result, err := client.request("tools/list", map[string]any{})
	if err != nil {
		return nil, err
	}
	var payload struct {
		Tools []map[string]any `json:"tools"`
	}
	if err := json.Unmarshal(result, &payload); err != nil {
		return nil, fmt.Errorf("decode tools/list result: %w", err)
	}
	return payload.Tools, nil
}

func (client *MCPClient) PID() (int, error) {
	if client == nil || client.command == nil || client.command.Process == nil {
		return 0, fmt.Errorf("MCP server process is not running")
	}
	return client.command.Process.Pid, nil
}

func (result MCPToolResult) TextPayload() (map[string]any, error) {
	for _, item := range result.Content {
		if item.Type != "text" {
			continue
		}
		payload := map[string]any{}
		if err := json.Unmarshal([]byte(item.Text), &payload); err != nil {
			return nil, fmt.Errorf("decode MCP text payload: %w", err)
		}
		if !reflect.DeepEqual(payload, result.StructuredContent) {
			return nil, fmt.Errorf("MCP text and structuredContent payloads differ")
		}
		return payload, nil
	}
	return nil, fmt.Errorf("MCP tool result did not include text content")
}

func callSmokeTool(client *MCPClient, name string, arguments map[string]any, expectError bool) (map[string]any, error) {
	result, err := client.CallTool(name, arguments)
	if err != nil {
		return nil, err
	}
	payload, err := result.TextPayload()
	if err != nil {
		return nil, err
	}
	if result.IsError != expectError {
		return nil, fmt.Errorf("%s isError=%v, want %v", name, result.IsError, expectError)
	}
	if !expectError && payload["ok"] != true {
		return nil, fmt.Errorf("%s reported ok=%v", name, payload["ok"])
	}
	return payload, nil
}

func (client *MCPClient) Close() error {
	if client == nil || client.closed {
		return nil
	}
	client.closed = true
	_ = client.stdin.Close()
	wait := make(chan error, 1)
	go func() {
		wait <- client.command.Wait()
	}()
	select {
	case err := <-wait:
		if err != nil {
			return fmt.Errorf("MCP server exit: %w: %s", err, strings.TrimSpace(client.stderr.String()))
		}
		return nil
	case <-time.After(3 * time.Second):
		_ = client.command.Process.Kill()
		err := <-wait
		return fmt.Errorf("MCP server close timeout: %v: %s", err, strings.TrimSpace(client.stderr.String()))
	}
}

func (client *MCPClient) request(method string, params map[string]any) (json.RawMessage, error) {
	id := client.nextID
	client.nextID++
	if err := client.encoder.Encode(map[string]any{
		"jsonrpc": "2.0",
		"id":      id,
		"method":  method,
		"params":  params,
	}); err != nil {
		return nil, fmt.Errorf("send MCP %s request: %w", method, err)
	}

	response := make(chan struct {
		value mcpResponse
		err   error
	}, 1)
	go func() {
		for {
			var value mcpResponse
			if err := client.decoder.Decode(&value); err != nil {
				response <- struct {
					value mcpResponse
					err   error
				}{err: err}
				return
			}
			if fmt.Sprint(value.ID) == fmt.Sprint(id) {
				response <- struct {
					value mcpResponse
					err   error
				}{value: value}
				return
			}
		}
	}()

	select {
	case decoded := <-response:
		if decoded.err != nil {
			return nil, fmt.Errorf("read MCP %s response: %w", method, decoded.err)
		}
		if decoded.value.Error != nil {
			return nil, fmt.Errorf("MCP %s error %d: %s", method, decoded.value.Error.Code, decoded.value.Error.Message)
		}
		return decoded.value.Result, nil
	case <-time.After(client.timeout):
		_ = client.command.Process.Kill()
		return nil, fmt.Errorf("MCP %s response timed out after %s", method, client.timeout)
	}
}

func (client *MCPClient) notify(method string, params map[string]any) error {
	if err := client.encoder.Encode(map[string]any{
		"jsonrpc": "2.0",
		"method":  method,
		"params":  params,
	}); err != nil {
		return fmt.Errorf("send MCP %s notification: %w", method, err)
	}
	return nil
}

func mergedProcessEnv(overrides map[string]string) []string {
	overrideKeys := map[string]struct{}{}
	for key := range overrides {
		overrideKeys[strings.ToUpper(key)] = struct{}{}
	}
	env := make([]string, 0, len(os.Environ())+len(overrides))
	for _, item := range os.Environ() {
		key, _, ok := strings.Cut(item, "=")
		if !ok {
			continue
		}
		if _, overridden := overrideKeys[strings.ToUpper(key)]; !overridden {
			env = append(env, item)
		}
	}
	for key, value := range overrides {
		env = append(env, key+"="+value)
	}
	return env
}
