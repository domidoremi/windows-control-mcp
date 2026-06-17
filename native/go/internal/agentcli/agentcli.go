package agentcli

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"net"
	"net/http"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"strconv"
	"strings"
	"syscall"
	"time"

	"github.com/domidoremi/windows-control-mcp/native-go/internal/core"
)

const agentRuntimeFile = "agent.json"
const defaultAgentPort = 43127

type RuntimeInfo struct {
	PID       int    `json:"pid"`
	Port      int    `json:"port"`
	Token     string `json:"token"`
	StartedAt string `json:"startedAt"`
}

type statusResult struct {
	Status     string       `json:"status"`
	RuntimeDir string       `json:"runtimeDir"`
	Info       *RuntimeInfo `json:"info,omitempty"`
}

func Main(args []string, env map[string]string, stdout, stderr *os.File) int {
	command := "status"
	if len(args) > 0 && strings.TrimSpace(args[0]) != "" {
		command = strings.TrimSpace(args[0])
	}

	switch command {
	case "serve":
		if err := serve(env); err != nil {
			fmt.Fprintln(stderr, err)
			return 1
		}
		return 0
	case "start":
		status, err := start(env)
		if err != nil {
			writeJSON(stdout, map[string]any{"status": "error", "error": err.Error()})
			return 1
		}
		writeJSON(stdout, map[string]any{"status": status.Status, "runtimeDir": status.RuntimeDir, "info": status.Info, "duplicateStarted": false})
		return 0
	case "status":
		writeJSON(stdout, currentStatus(env))
		return 0
	case "stop":
		writeJSON(stdout, stop(env))
		return 0
	default:
		writeJSON(stdout, map[string]any{"status": "error", "error": "Unknown command: " + command})
		return 1
	}
}

func serve(env map[string]string) error {
	port := agentPort(env)
	token := env["WINDOWS_CONTROL_MCP_AGENT_TOKEN"]
	if token == "" {
		token = randomToken(24)
	}
	startedAt := time.Now().UTC()
	runtime := core.NewRuntime(runtimeEnv(env))

	listener, err := net.Listen("tcp", fmt.Sprintf("127.0.0.1:%d", port))
	if err != nil {
		return err
	}
	defer listener.Close()

	server := &http.Server{
		Handler: http.HandlerFunc(func(response http.ResponseWriter, request *http.Request) {
			switch {
			case request.URL.Path == "/health" && request.Method == http.MethodGet:
				sendJSON(response, http.StatusOK, map[string]any{
					"ok":             true,
					"pid":            os.Getpid(),
					"port":           port,
					"startedAt":      startedAt.Format(time.RFC3339),
					"agentAutoStart": false,
				})
				return
			case request.URL.Path == "/tools" && request.Method == http.MethodGet:
				if !authorized(request, token) {
					sendJSON(response, http.StatusUnauthorized, map[string]any{"ok": false, "error": "unauthorized"})
					return
				}
				tools := []string{}
				for _, tool := range runtime.ListTools() {
					tools = append(tools, tool.Name)
				}
				sendJSON(response, http.StatusOK, map[string]any{"tools": tools})
				return
			case request.URL.Path == "/call" && request.Method == http.MethodPost:
				if !authorized(request, token) {
					sendJSON(response, http.StatusUnauthorized, map[string]any{"ok": false, "error": "unauthorized"})
					return
				}
				defer request.Body.Close()
				body := map[string]any{}
				if err := json.NewDecoder(request.Body).Decode(&body); err != nil {
					sendJSON(response, http.StatusBadRequest, map[string]any{"ok": false, "error": "invalid_json"})
					return
				}
				name, _ := body["name"].(string)
				if strings.TrimSpace(name) == "" {
					sendJSON(response, http.StatusBadRequest, map[string]any{"ok": false, "error": "name is required"})
					return
				}
				arguments, _ := body["arguments"].(map[string]any)
				sendJSON(response, http.StatusOK, runtime.RunTool(name, arguments))
				return
			default:
				sendJSON(response, http.StatusNotFound, map[string]any{"ok": false, "error": "not_found"})
			}
		}),
	}

	if err := writeInfo(env, RuntimeInfo{
		PID:       os.Getpid(),
		Port:      port,
		Token:     token,
		StartedAt: startedAt.Format(time.RFC3339),
	}); err != nil {
		return err
	}
	defer clearInfo(env)

	ctx, cancel := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer cancel()
	go func() {
		<-ctx.Done()
		_ = server.Shutdown(context.Background())
	}()

	if err := server.Serve(listener); err != nil && err != http.ErrServerClosed {
		return err
	}
	return nil
}

func start(env map[string]string) (statusResult, error) {
	before := currentStatus(env)
	if before.Status == "running" {
		return before, nil
	}
	if before.Status == "stale" {
		_ = clearInfo(env)
	}

	exe, err := os.Executable()
	if err != nil {
		return statusResult{}, err
	}
	cmd := exec.Command(exe, "serve")
	cmd.Stdout = nil
	cmd.Stderr = nil
	cmd.Stdin = nil
	cmd.Dir = filepath.Dir(exe)
	cmd.Env = mergedEnv(env)
	if err := cmd.Start(); err != nil {
		return statusResult{}, err
	}
	_ = cmd.Process.Release()
	return waitForRunning(env, 3*time.Second)
}

func stop(env map[string]string) map[string]any {
	current := currentStatus(env)
	if current.Status != "running" || current.Info == nil {
		if current.Status == "stale" {
			_ = clearInfo(env)
		}
		return map[string]any{"status": current.Status, "runtimeDir": current.RuntimeDir, "info": current.Info, "stopped": false}
	}

	process, err := os.FindProcess(current.Info.PID)
	if err != nil {
		return map[string]any{"status": "error", "runtimeDir": current.RuntimeDir, "info": current.Info, "error": err.Error()}
	}
	if err := process.Kill(); err != nil {
		return map[string]any{"status": "error", "runtimeDir": current.RuntimeDir, "info": current.Info, "error": err.Error()}
	}
	_ = clearInfo(env)
	return map[string]any{"status": current.Status, "runtimeDir": current.RuntimeDir, "info": current.Info, "stopped": true}
}

func waitForRunning(env map[string]string, timeout time.Duration) (statusResult, error) {
	deadline := time.Now().Add(timeout)
	for time.Now().Before(deadline) {
		status := currentStatus(env)
		if status.Status == "running" {
			return status, nil
		}
		time.Sleep(100 * time.Millisecond)
	}
	return currentStatus(env), nil
}

func currentStatus(env map[string]string) statusResult {
	info, err := readInfo(env)
	if err != nil || info == nil {
		return statusResult{Status: "stopped", RuntimeDir: runtimeDir(env)}
	}
	if !isProcessAlive(info.PID) {
		return statusResult{Status: "stale", RuntimeDir: runtimeDir(env), Info: info}
	}
	return statusResult{Status: "running", RuntimeDir: runtimeDir(env), Info: info}
}

func runtimeDir(env map[string]string) string {
	if value := env["WINDOWS_CONTROL_MCP_RUNTIME_DIR"]; value != "" {
		return value
	}
	if value := env["LOCALAPPDATA"]; value != "" {
		return filepath.Join(value, "WindowsControlMcp")
	}
	return filepath.Join(os.TempDir(), "WindowsControlMcp")
}

func runtimeFile(env map[string]string) string {
	return filepath.Join(runtimeDir(env), agentRuntimeFile)
}

func writeInfo(env map[string]string, info RuntimeInfo) error {
	if err := os.MkdirAll(runtimeDir(env), 0o755); err != nil {
		return err
	}
	data, err := json.MarshalIndent(info, "", "  ")
	if err != nil {
		return err
	}
	return os.WriteFile(runtimeFile(env), append(data, '\n'), 0o644)
}

func readInfo(env map[string]string) (*RuntimeInfo, error) {
	data, err := os.ReadFile(runtimeFile(env))
	if err != nil {
		if os.IsNotExist(err) {
			return nil, nil
		}
		return nil, err
	}
	var info RuntimeInfo
	if err := json.Unmarshal(data, &info); err != nil {
		return nil, nil
	}
	return &info, nil
}

func clearInfo(env map[string]string) error {
	err := os.Remove(runtimeFile(env))
	if os.IsNotExist(err) {
		return nil
	}
	return err
}

func isProcessAlive(pid int) bool {
	if pid <= 0 {
		return false
	}
	output, err := exec.Command("tasklist", "/FI", fmt.Sprintf("PID eq %d", pid), "/FO", "CSV", "/NH").CombinedOutput()
	if err != nil {
		return false
	}
	text := strings.TrimSpace(string(output))
	if text == "" || strings.Contains(text, "No tasks are running") {
		return false
	}
	return strings.Contains(text, strconv.Itoa(pid))
}

func writeJSON(stdout *os.File, body any) {
	encoder := json.NewEncoder(stdout)
	encoder.SetIndent("", "  ")
	_ = encoder.Encode(body)
}

func sendJSON(response http.ResponseWriter, statusCode int, body any) {
	response.Header().Set("content-type", "application/json; charset=utf-8")
	response.Header().Set("cache-control", "no-store")
	response.WriteHeader(statusCode)
	_ = json.NewEncoder(response).Encode(body)
}

func authorized(request *http.Request, token string) bool {
	return request.Header.Get("Authorization") == "Bearer "+token
}

func randomToken(byteCount int) string {
	bytes := make([]byte, byteCount)
	if _, err := rand.Read(bytes); err != nil {
		return fmt.Sprintf("token-%d", time.Now().UnixNano())
	}
	return hex.EncodeToString(bytes)
}

func runtimeEnv(env map[string]string) core.RuntimeEnv {
	next := core.RuntimeEnv{}
	for key, value := range env {
		next[key] = value
	}
	return next
}

func mergedEnv(env map[string]string) []string {
	next := map[string]string{}
	for _, item := range os.Environ() {
		if key, value, ok := strings.Cut(item, "="); ok {
			next[key] = value
		}
	}
	for key, value := range env {
		next[key] = value
	}
	result := make([]string, 0, len(next))
	for key, value := range next {
		result = append(result, key+"="+value)
	}
	return result
}

func agentPort(env map[string]string) int {
	if value := strings.TrimSpace(env["WINDOWS_CONTROL_MCP_AGENT_PORT"]); value != "" {
		if parsed, err := strconv.Atoi(value); err == nil && parsed > 0 {
			return parsed
		}
	}
	return defaultAgentPort
}
