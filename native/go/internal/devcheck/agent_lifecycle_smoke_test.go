package devcheck

import (
	"fmt"
	"slices"
	"testing"

	"github.com/domidoremi/windows-control-mcp/native-go/internal/agentcli"
)

func TestExecuteAgentLifecycleSmoke(t *testing.T) {
	runner := &fakeAgentLifecycleRunner{results: []agentLifecycleCommandResult{
		{Status: "stopped"},
		{Status: "running", Info: &agentcli.RuntimeInfo{PID: 1234}},
		{Status: "running", Info: &agentcli.RuntimeInfo{PID: 1234}},
		{Status: "running", Info: &agentcli.RuntimeInfo{PID: 1234}},
		{Status: "running", Info: &agentcli.RuntimeInfo{PID: 1234}, Stopped: true},
	}}

	result, err := executeAgentLifecycleSmoke(runner)
	if err != nil {
		t.Fatalf("executeAgentLifecycleSmoke() error = %v", err)
	}
	if result.Step != "agent-lifecycle-smoke-ok" || result.PID != 1234 {
		t.Fatalf("result = %#v", result)
	}
	wantCommands := []string{"stop", "start", "start", "status", "stop"}
	if !slices.Equal(runner.commands, wantCommands) {
		t.Fatalf("commands = %#v, want %#v", runner.commands, wantCommands)
	}
}

func TestExecuteAgentLifecycleSmokeRejectsDuplicateAgent(t *testing.T) {
	runner := &fakeAgentLifecycleRunner{results: []agentLifecycleCommandResult{
		{Status: "stopped"},
		{Status: "running", Info: &agentcli.RuntimeInfo{PID: 1234}},
		{Status: "running", Info: &agentcli.RuntimeInfo{PID: 5678}},
	}}

	_, err := executeAgentLifecycleSmoke(runner)
	if err == nil || err.Error() != "duplicate agent was started: first pid=1234 second pid=5678" {
		t.Fatalf("error = %v", err)
	}
}

type fakeAgentLifecycleRunner struct {
	commands []string
	results  []agentLifecycleCommandResult
}

func (runner *fakeAgentLifecycleRunner) Run(command string) (agentLifecycleCommandResult, error) {
	runner.commands = append(runner.commands, command)
	index := len(runner.commands) - 1
	if index >= len(runner.results) {
		return agentLifecycleCommandResult{}, fmt.Errorf("unexpected command %q", command)
	}
	return runner.results[index], nil
}
