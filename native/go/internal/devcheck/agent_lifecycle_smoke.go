package devcheck

import (
	"bytes"
	"encoding/json"
	"fmt"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strconv"
	"strings"

	"github.com/domidoremi/windows-control-mcp/native-go/internal/agentcli"
)

type AgentLifecycleSmokeOptions struct {
	Root string
}

type AgentLifecycleSmokeResult struct {
	Step       string `json:"step"`
	PID        int    `json:"pid"`
	RuntimeDir string `json:"runtimeDir"`
}

type agentLifecycleCommandResult struct {
	Status  string                `json:"status"`
	Info    *agentcli.RuntimeInfo `json:"info,omitempty"`
	Stopped bool                  `json:"stopped,omitempty"`
}

type agentLifecycleCommandRunner interface {
	Run(command string) (agentLifecycleCommandResult, error)
}

type agentLifecycleBinaryRunner struct {
	binaryPath string
	env        []string
}

func RunAgentLifecycleSmoke(options AgentLifecycleSmokeOptions) (AgentLifecycleSmokeResult, error) {
	root := options.Root
	if root == "" {
		root = DefaultRoot()
	}
	absoluteRoot, err := filepath.Abs(root)
	if err != nil {
		return AgentLifecycleSmokeResult{}, fmt.Errorf("resolve repository root: %w", err)
	}

	tempDir, err := os.MkdirTemp("", "windows-control-mcp-agent-lifecycle-")
	if err != nil {
		return AgentLifecycleSmokeResult{}, fmt.Errorf("create smoke directory: %w", err)
	}
	defer os.RemoveAll(tempDir)

	binaryName := "windows-control-agent"
	if runtime.GOOS == "windows" {
		binaryName += ".exe"
	}
	binaryPath := filepath.Join(tempDir, binaryName)
	if err := buildAgentBinary(absoluteRoot, binaryPath); err != nil {
		return AgentLifecycleSmokeResult{}, err
	}

	port, err := reserveAgentLifecyclePort()
	if err != nil {
		return AgentLifecycleSmokeResult{}, err
	}
	runtimeDir := filepath.Join(tempDir, "runtime")
	runner := &agentLifecycleBinaryRunner{
		binaryPath: binaryPath,
		env: mergedAgentLifecycleEnv(map[string]string{
			"WINDOWS_CONTROL_MCP_AGENT_PORT":  strconv.Itoa(port),
			"WINDOWS_CONTROL_MCP_RUNTIME_DIR": runtimeDir,
		}),
	}
	defer runner.Run("stop")

	result, err := executeAgentLifecycleSmoke(runner)
	if err != nil {
		return AgentLifecycleSmokeResult{}, err
	}
	result.RuntimeDir = runtimeDir
	return result, nil
}

func executeAgentLifecycleSmoke(runner agentLifecycleCommandRunner) (AgentLifecycleSmokeResult, error) {
	stopped, err := runner.Run("stop")
	if err != nil {
		return AgentLifecycleSmokeResult{}, err
	}
	if stopped.Status == "running" {
		return AgentLifecycleSmokeResult{}, fmt.Errorf("initial stop left the agent running")
	}

	started, err := runner.Run("start")
	if err != nil {
		return AgentLifecycleSmokeResult{}, err
	}
	if started.Status != "running" || started.Info == nil || started.Info.PID <= 0 {
		return AgentLifecycleSmokeResult{}, fmt.Errorf("start did not report a running agent")
	}

	secondStart, err := runner.Run("start")
	if err != nil {
		return AgentLifecycleSmokeResult{}, err
	}
	if secondStart.Status != "running" || secondStart.Info == nil {
		return AgentLifecycleSmokeResult{}, fmt.Errorf("second start did not report a running agent")
	}
	if secondStart.Info.PID != started.Info.PID {
		return AgentLifecycleSmokeResult{}, fmt.Errorf("duplicate agent was started: first pid=%d second pid=%d", started.Info.PID, secondStart.Info.PID)
	}

	status, err := runner.Run("status")
	if err != nil {
		return AgentLifecycleSmokeResult{}, err
	}
	if status.Status != "running" || status.Info == nil || status.Info.PID != started.Info.PID {
		return AgentLifecycleSmokeResult{}, fmt.Errorf("status did not report the started agent pid=%d", started.Info.PID)
	}

	stoppedAgain, err := runner.Run("stop")
	if err != nil {
		return AgentLifecycleSmokeResult{}, err
	}
	if !stoppedAgain.Stopped {
		return AgentLifecycleSmokeResult{}, fmt.Errorf("final stop did not stop the agent pid=%d", started.Info.PID)
	}

	return AgentLifecycleSmokeResult{
		Step: "agent-lifecycle-smoke-ok",
		PID:  started.Info.PID,
	}, nil
}

func buildAgentBinary(root string, binaryPath string) error {
	command := exec.Command("go", "-C", filepath.Join(root, "native", "go"), "build", "-o", binaryPath, "./cmd/windows-control-agent")
	output, err := command.CombinedOutput()
	if err != nil {
		return fmt.Errorf("build agent binary: %w: %s", err, strings.TrimSpace(string(output)))
	}
	return nil
}

func reserveAgentLifecyclePort() (int, error) {
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		return 0, fmt.Errorf("reserve agent port: %w", err)
	}
	defer listener.Close()
	address, ok := listener.Addr().(*net.TCPAddr)
	if !ok || address.Port <= 0 {
		return 0, fmt.Errorf("reserve agent port: unexpected address %q", listener.Addr())
	}
	return address.Port, nil
}

func (runner *agentLifecycleBinaryRunner) Run(command string) (agentLifecycleCommandResult, error) {
	process := exec.Command(runner.binaryPath, command)
	process.Dir = filepath.Dir(runner.binaryPath)
	process.Env = runner.env
	var stdout bytes.Buffer
	var stderr bytes.Buffer
	process.Stdout = &stdout
	process.Stderr = &stderr
	if err := process.Run(); err != nil {
		return agentLifecycleCommandResult{}, fmt.Errorf("agent %s failed: %w: %s", command, err, strings.TrimSpace(stderr.String()))
	}

	var result agentLifecycleCommandResult
	if err := json.Unmarshal(stdout.Bytes(), &result); err != nil {
		return agentLifecycleCommandResult{}, fmt.Errorf("decode agent %s output: %w: %s", command, err, strings.TrimSpace(stdout.String()))
	}
	return result, nil
}

func mergedAgentLifecycleEnv(overrides map[string]string) []string {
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
