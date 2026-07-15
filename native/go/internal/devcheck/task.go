package devcheck

import (
	"fmt"
	"io"
	"os/exec"
	"path/filepath"
	"sort"
)

type TaskDefinition struct {
	ID            string   `json:"id"`
	Executable    string   `json:"executable"`
	Args          []string `json:"args"`
	ResourceClass string   `json:"resourceClass"`
}

type TaskRunResult struct {
	ID            string   `json:"id"`
	Command       []string `json:"command"`
	ResourceClass string   `json:"resourceClass"`
	Status        int      `json:"status"`
}

func DefaultTaskDefinitions() []TaskDefinition {
	definitions := []TaskDefinition{
		goTask("build", "medium", "build", "./..."),
		goTask("test", "medium", "test", "./..."),
		goTask("test:unit", "medium", "test", "./..."),
		smokeTask("smoke", "medium", "core"),
		devTask("smoke:agent-lifecycle", "medium", "agent-lifecycle-smoke"),
		smokeTask("smoke:native-go", "high", "native-go"),
		smokeTask("smoke:desktop-diagnostics", "high", "desktop-diagnostics"),
		smokeTask("smoke:install-rollback", "medium", "install-rollback"),
		smokeTask("smoke:dom-provider", "high", "dom-provider"),
		smokeTask("smoke:maa-provider", "high", "maa-provider"),
		smokeTask("smoke:maa-native-health", "high", "maa-native-health"),
		smokeTask("smoke:maa-native-win32", "high", "maa-native-win32"),
		smokeTask("smoke:maa-win32", "high", "maa-provider", "win32"),
		smokeTask("smoke:maa-action", "high", "maa-provider", "action"),
		smokeTask("smoke:maa-workflow", "high", "maa-provider", "workflow"),
		smokeTask("smoke:uia-action", "high", "uia-action"),
		smokeTask("smoke:minimized-window", "high", "minimized-window"),
		smokeTask("smoke:optional", "medium", "optional"),
		smokeTask("smoke:performance", "high", "performance"),
		agentTask("start:agent", "medium", "start"),
		agentTask("status:agent", "low", "status"),
		agentTask("stop:agent", "medium", "stop"),
		devTask("install:dev", "medium", "install-client"),
		devTask("uninstall:dev", "medium", "uninstall-client"),
		devTask("check:client-config", "low", "client-config-check"),
		devTask("check:codex-config", "low", "client-config-check", "--client", "codex"),
		devTask("check:agent-session", "low", "agent-session-check"),
		goTestTask("check:agent-session-self-test", "TestAgentSessionCheckContract"),
		goTestTask("check:client-config-self-test", "TestClientConfigCheckContract"),
		devTask("check:install-diagnostics-contract", "low", "install-diagnostics-contract-check"),
		goTestTask("check:install-diagnostics-contract-self-test", "TestInstallDiagnosticsContractCheckContract"),
		devTask("check:agent-readiness", "low", "agent-readiness-check"),
		goTestTask("check:agent-readiness-self-test", "TestAgentReadinessCheckContract"),
		devTask("check:workflow-recovery-contract", "low", "workflow-recovery-contract-check"),
		goTestTask("check:workflow-recovery-contract-self-test", "TestWorkflowRecoveryContractCheckContract"),
		devTask("check:provider-host-contract", "low", "provider-host-contract-check"),
		goTestTask("check:provider-host-contract-self-test", "TestProviderHostContractCheckContract"),
		devTask("check:workspace", "low", "workspace-check"),
		goTestTask("check:workspace-self-test", "TestWorkspaceCheckContract"),
		devTask("check:script-references", "low", "script-reference-check"),
		goTestTask("check:script-references-self-test", "TestScriptReferenceCheckContract"),
		devTask("check:smoke-contract", "low", "smoke-contract-check"),
		goTestTask("check:smoke-contract-self-test", "TestSmokeContractCheckContract"),
		devTask("check:readme-commands", "low", "readme-command-check"),
		goTestTask("check:readme-commands-self-test", "TestReadmeCommandCheckContract"),
		devTask("check:validation-matrix", "low", "validation-matrix-check"),
		goTestTask("check:validation-self-test", "TestValidationMatrixCheckContract"),
		{ID: "check:diff-whitespace", Executable: "git", Args: []string{"diff", "--check"}, ResourceClass: "low"},
		devTask("check:lightweight", "low", "validation-matrix-check", "--phase", "lightweight", "--run"),
		devTask("check:go-unit", "medium", "validation-matrix-check", "--phase", "go-unit", "--run", "--allow-resource", "medium"),
		devTask("check:core-smoke", "medium", "validation-matrix-check", "--phase", "core-smoke", "--run", "--allow-resource", "medium"),
		devTask("check:host-provider", "high", "validation-matrix-check", "--phase", "host-provider-smoke", "--run", "--allow-resource", "high"),
		devTask("check:all", "high", "validation-matrix-check", "--run-all", "--allow-resource", "high"),
		devTask("check:publication", "low", "publication-check"),
		goTestTask("check:publication-self-test", "TestPublicationCheckContract"),
	}
	sort.Slice(definitions, func(left, right int) bool {
		return definitions[left].ID < definitions[right].ID
	})
	return definitions
}

func TaskDefinitionByID(id string) (TaskDefinition, bool) {
	for _, definition := range DefaultTaskDefinitions() {
		if definition.ID == id {
			return definition, true
		}
	}
	return TaskDefinition{}, false
}

func RunTask(root string, id string, extraArgs []string, stdout io.Writer, stderr io.Writer) (TaskRunResult, error) {
	definition, ok := TaskDefinitionByID(id)
	if !ok {
		return TaskRunResult{ID: id, Status: 2}, fmt.Errorf("unknown task: %s", id)
	}
	return RunTaskDefinition(root, definition, extraArgs, stdout, stderr)
}

func RunTaskDefinition(root string, definition TaskDefinition, extraArgs []string, stdout io.Writer, stderr io.Writer) (TaskRunResult, error) {
	if root == "" {
		root = DefaultRoot()
	}
	absoluteRoot, err := filepath.Abs(root)
	if err != nil {
		return TaskRunResult{ID: definition.ID, Status: 2}, fmt.Errorf("resolve task root: %w", err)
	}
	args := append(append([]string{}, definition.Args...), extraArgs...)
	result := TaskRunResult{
		ID:            definition.ID,
		Command:       append([]string{definition.Executable}, args...),
		ResourceClass: definition.ResourceClass,
		Status:        0,
	}
	command := exec.Command(definition.Executable, args...)
	command.Dir = filepath.Clean(absoluteRoot)
	command.Stdout = stdout
	command.Stderr = stderr
	if err := command.Run(); err != nil {
		result.Status = 1
		if exitError, ok := err.(*exec.ExitError); ok {
			result.Status = exitError.ExitCode()
		}
		return result, err
	}
	return result, nil
}

func goTask(id string, resourceClass string, args ...string) TaskDefinition {
	return TaskDefinition{ID: id, Executable: "go", Args: append([]string{"-C", "native\\go"}, args...), ResourceClass: resourceClass}
}

func devTask(id string, resourceClass string, args ...string) TaskDefinition {
	return goTask(id, resourceClass, append([]string{"run", "./cmd/windows-control-dev"}, args...)...)
}

func smokeTask(id string, resourceClass string, args ...string) TaskDefinition {
	return goTask(id, resourceClass, append([]string{"run", "./cmd/windows-control-smoke"}, args...)...)
}

func agentTask(id string, resourceClass string, args ...string) TaskDefinition {
	return goTask(id, resourceClass, append([]string{"run", "./cmd/windows-control-agent"}, args...)...)
}

func goTestTask(id string, testName string) TaskDefinition {
	return goTask(id, "low", "test", "./internal/devcheck", "-run", testName)
}
