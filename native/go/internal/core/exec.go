package core

import (
	"bytes"
	"context"
	"errors"
	"os/exec"
	"strings"
	"time"
)

const maxExecOutputChars = 120000

type execInput struct {
	argv      any
	cwd       any
	timeoutMs any
}

var argvRunner = runArgvOnly

func (runtime *Runtime) execRun(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	if blocked := runtime.intrusiveSystemActionPreflight(tool, startedAt, args); blocked != nil {
		return blocked
	}
	reason := stringValue(args["reason"], "")
	if reason == "" && IsTrustedFullAuto(runtime.env) {
		reason = fullAutoReason(tool, runtime.env)
	}
	execution, err := argvRunner(execInput{
		argv:      args["argv"],
		cwd:       args["cwd"],
		timeoutMs: args["timeoutMs"],
	})
	if err != nil {
		return Failure(tool, startedAt, "validation_failed", err.Error(), "Pass argv as a non-empty string array without null bytes.", JSONObject{
			"argvOnly":          true,
			"shell":             false,
			"automationProfile": ResolveAutomationProfile(runtime.env),
			"trustedFullAuto":   IsTrustedFullAuto(runtime.env),
		}, false)
	}
	exitCode, _ := numericValue(execution["exitCode"])
	audit, err := writeAuditRecord(runtime.env, JSONObject{
		"action":     tool.Name,
		"capability": tool.Capability,
		"profile":    ResolveAutomationProfile(runtime.env),
		"reason":     reason,
		"summary": JSONObject{
			"argv":        stringSlice(args["argv"]),
			"cwd":         nullableString(stringValue(args["cwd"], "")),
			"exitCode":    execution["exitCode"],
			"timedOut":    execution["timedOut"] == true,
			"stdoutBytes": execution["stdoutBytes"],
			"stderrBytes": execution["stderrBytes"],
			"shell":       false,
		},
	})
	if err != nil {
		return Failure(tool, startedAt, "provider_unavailable", "exec.run could not write the audit record.", "Check WINDOWS_CONTROL_MCP_RUNTIME_DIR permissions.", JSONObject{
			"argvOnly":          true,
			"shell":             false,
			"automationProfile": ResolveAutomationProfile(runtime.env),
			"trustedFullAuto":   IsTrustedFullAuto(runtime.env),
		}, true)
	}
	data := JSONObject{
		"auditId":   audit["auditId"],
		"execution": execution,
	}
	warnings := []string{}
	if exitCode != 0 {
		warnings = append(warnings, "Process exited with a non-zero status.")
	}
	evidence := JSONObject{
		"argvOnly":          true,
		"shell":             false,
		"auditPath":         audit["auditPath"],
		"reason":            reason,
		"automationProfile": ResolveAutomationProfile(runtime.env),
		"trustedFullAuto":   IsTrustedFullAuto(runtime.env),
		"expectedImpact":    stringSlice(args["expectedImpact"]),
		"nativeRuntime":     "go",
	}
	result := Success(tool, startedAt, data, evidence)
	result["warnings"] = warnings
	return result
}

func runArgvOnly(input execInput) (JSONObject, error) {
	argv := stringSlice(input.argv)
	if len(argv) == 0 {
		return nil, errors.New("exec.run requires a non-empty argv string array.")
	}
	for _, item := range argv {
		if item == "" {
			return nil, errors.New("exec.run requires a non-empty argv string array.")
		}
		if strings.ContainsRune(item, 0) {
			return nil, errors.New("exec.run argv must not contain null bytes.")
		}
	}
	timeoutMs := clampInt(int(numberValue(input.timeoutMs, 5000)), 100, 60000)
	ctx, cancel := context.WithTimeout(context.Background(), time.Duration(timeoutMs)*time.Millisecond)
	defer cancel()
	cmd := exec.CommandContext(ctx, argv[0], argv[1:]...)
	cwd := stringValue(input.cwd, "")
	if cwd != "" {
		cmd.Dir = cwd
	}
	var stdout bytes.Buffer
	var stderr bytes.Buffer
	cmd.Stdout = &stdout
	cmd.Stderr = &stderr
	err := cmd.Run()
	stdoutText := stdout.String()
	stderrText := stderr.String()
	timedOut := ctx.Err() == context.DeadlineExceeded
	exitCode := any(0)
	signal := any(nil)
	errorText := any(nil)
	if err != nil {
		errorText = err.Error()
		exitCode = nil
		if exitError, ok := err.(*exec.ExitError); ok {
			exitCode = exitError.ExitCode()
		}
	}
	return JSONObject{
		"argv":        argv,
		"cwd":         nullableString(cwd),
		"exitCode":    exitCode,
		"signal":      signal,
		"stdout":      truncateExecOutput(stdoutText),
		"stderr":      truncateExecOutput(stderrText),
		"stdoutBytes": len([]byte(stdoutText)),
		"stderrBytes": len([]byte(stderrText)),
		"timedOut":    timedOut,
		"shell":       false,
		"error":       errorText,
	}, nil
}

func truncateExecOutput(text string) string {
	if len(text) <= maxExecOutputChars {
		return text
	}
	return text[:maxExecOutputChars] + "\n[truncated]"
}
