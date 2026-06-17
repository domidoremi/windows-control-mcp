package core

import (
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"time"
)

func (runtime *Runtime) adminRequest(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	if blocked := runtime.intrusiveSystemActionPreflight(tool, startedAt, args); blocked != nil {
		return blocked
	}
	reason := strings.TrimSpace(stringValue(args["reason"], ""))
	if reason == "" && IsTrustedFullAuto(runtime.env) {
		reason = fullAutoReason(tool, runtime.env)
	}
	request, err := createAdminRequest(runtime.env, JSONObject{
		"action":         args["action"],
		"reason":         reason,
		"expectedImpact": args["expectedImpact"],
	})
	if err != nil {
		return Failure(tool, startedAt, "validation_failed", err.Error(), "Provide action and reason before creating an admin request record.", JSONObject{
			"noElevationPerformed": true,
			"brokerRequired":       true,
			"automationProfile":    ResolveAutomationProfile(runtime.env),
			"trustedFullAuto":      IsTrustedFullAuto(runtime.env),
		}, false)
	}
	audit, err := writeAuditRecord(runtime.env, JSONObject{
		"action":     tool.Name,
		"capability": tool.Capability,
		"profile":    ResolveAutomationProfile(runtime.env),
		"reason":     reason,
		"summary": JSONObject{
			"requestedAction":      nullableString(stringValue(args["action"], "")),
			"pendingRequestPath":   stringValue(request["path"], ""),
			"noElevationPerformed": true,
		},
	})
	if err != nil {
		return Failure(tool, startedAt, "provider_unavailable", "admin.request could not write the audit record.", "Check WINDOWS_CONTROL_MCP_RUNTIME_DIR permissions.", JSONObject{
			"noElevationPerformed": true,
			"brokerRequired":       true,
			"adminRequestPath":     request["path"],
			"automationProfile":    ResolveAutomationProfile(runtime.env),
			"trustedFullAuto":      IsTrustedFullAuto(runtime.env),
		}, true)
	}
	return Success(tool, startedAt, request, JSONObject{
		"auditId":              audit["auditId"],
		"auditPath":            audit["auditPath"],
		"noElevationPerformed": true,
		"brokerRequired":       true,
		"automationProfile":    ResolveAutomationProfile(runtime.env),
		"trustedFullAuto":      IsTrustedFullAuto(runtime.env),
		"expectedImpact":       stringSlice(args["expectedImpact"]),
		"nativeRuntime":        "go",
	})
}

func createAdminRequest(env RuntimeEnv, input JSONObject) (JSONObject, error) {
	action := strings.TrimSpace(stringValue(input["action"], ""))
	reason := strings.TrimSpace(stringValue(input["reason"], ""))
	if action == "" {
		return nil, errors.New("admin.request requires action.")
	}
	if reason == "" {
		return nil, errors.New("admin.request requires reason unless an automation profile supplies one.")
	}

	id := "admin_" + randomHexID()
	dir := filepath.Join(runtimeDir(env), "pending-admin")
	path := filepath.Join(dir, id+".json")
	request := JSONObject{
		"id":             id,
		"status":         "pending",
		"createdAt":      time.Now().UTC().Format(time.RFC3339Nano),
		"action":         action,
		"reason":         reason,
		"expectedImpact": stringSlice(input["expectedImpact"]),
		"brokerRequired": true,
	}
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return nil, err
	}
	if err := writePrettyJSON(path, request); err != nil {
		return nil, err
	}
	return JSONObject{
		"request": request,
		"path":    path,
	}, nil
}

func writeAuditRecord(env RuntimeEnv, input JSONObject) (JSONObject, error) {
	id := stringValue(input["auditId"], "")
	if id == "" {
		id = "audit_" + randomHexID()
	}
	dir := filepath.Join(runtimeDir(env), "audit")
	path := filepath.Join(dir, id+".json")
	record := JSONObject{
		"id":         id,
		"createdAt":  time.Now().UTC().Format(time.RFC3339Nano),
		"action":     stringValue(input["action"], ""),
		"capability": stringValue(input["capability"], ""),
		"profile":    stringValue(input["profile"], ""),
		"reason":     stringValue(input["reason"], ""),
		"summary":    objectOrEmpty(input["summary"]),
	}
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return nil, err
	}
	if err := writePrettyJSON(path, record); err != nil {
		return nil, err
	}
	return JSONObject{
		"auditId":   id,
		"auditPath": path,
	}, nil
}

func fullAutoReason(tool ToolDefinition, env RuntimeEnv) string {
	return ResolveAutomationProfile(env) + " profile: " + tool.Name
}

func randomHexID() string {
	var bytes [16]byte
	if _, err := rand.Read(bytes[:]); err != nil {
		return time.Now().UTC().Format("20060102T150405.000000000")
	}
	return hex.EncodeToString(bytes[:])
}

func writePrettyJSON(path string, value any) error {
	encoded, err := json.MarshalIndent(value, "", "  ")
	if err != nil {
		return err
	}
	encoded = append(encoded, '\n')
	return os.WriteFile(path, encoded, 0o644)
}
