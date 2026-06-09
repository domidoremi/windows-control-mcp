package core

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"os/exec"
	"strings"
	"time"
)

var clipboardWriter = runPowerShellClipboardSet

func writeClipboardText(env RuntimeEnv, text string) (JSONObject, error) {
	return clipboardWriter(env, text)
}

func runPowerShellClipboardSet(_ RuntimeEnv, text string) (JSONObject, error) {
	ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
	defer cancel()
	script := `
$inputText = [Console]::In.ReadToEnd();
Set-Clipboard -Value $inputText -ErrorAction Stop;
[pscustomobject]@{
  type = "text";
  length = $inputText.Length
} | ConvertTo-Json -Compress
`
	cmd := exec.CommandContext(ctx, "powershell", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script)
	cmd.Stdin = strings.NewReader(text)
	var stdout bytes.Buffer
	var stderr bytes.Buffer
	cmd.Stdout = &stdout
	cmd.Stderr = &stderr
	if err := cmd.Run(); err != nil {
		message := strings.TrimSpace(stderr.String())
		if message == "" {
			message = err.Error()
		}
		return nil, errors.New(message)
	}
	var payload map[string]any
	if err := json.Unmarshal(stdout.Bytes(), &payload); err != nil {
		return nil, err
	}
	return JSONObject(payload), nil
}
