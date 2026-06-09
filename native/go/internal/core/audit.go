package core

import (
	"encoding/json"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"time"
)

type auditCandidate struct {
	file    string
	mtimeMs int64
}

func (runtime *Runtime) auditQuery(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	auditID := strings.TrimSpace(stringValue(args["auditId"], ""))
	planIDFilter := strings.TrimSpace(stringValue(args["planId"], ""))
	idempotencyKeyFilter := strings.TrimSpace(stringValue(args["idempotencyKey"], ""))
	sourceAuditIDFilter := strings.TrimSpace(stringValue(args["sourceAuditId"], ""))
	recoveryPatchSourceAuditIDFilter := strings.TrimSpace(stringValue(args["recoveryPatchSourceAuditId"], ""))
	actionFilter := strings.TrimSpace(stringValue(args["action"], ""))
	outcomeFilter := strings.TrimSpace(stringValue(args["outcome"], ""))
	since := strings.TrimSpace(stringValue(args["since"], ""))
	includeSummary, _ := args["includeSummary"].(bool)
	limit := boundedInt(args["limit"], 10, 1, 50)
	maxScan := boundedInt(args["maxScan"], 200, 1, 1000)

	if auditID != "" && !isSafeAuditID(auditID) {
		return Failure(tool, startedAt, "validation_failed", "audit.query auditId is invalid.", "Use an auditId returned by auditSummary.auditId.", JSONObject{"auditIdLength": len(auditID)}, false)
	}
	if sourceAuditIDFilter != "" && !isSafeAuditID(sourceAuditIDFilter) {
		return Failure(tool, startedAt, "validation_failed", "audit.query sourceAuditId is invalid.", "Use an audit id returned by auditSummary.auditId or sourceAuditId.", JSONObject{"filterName": "sourceAuditId", "sourceAuditIdLength": len(sourceAuditIDFilter)}, false)
	}
	if recoveryPatchSourceAuditIDFilter != "" && !isSafeAuditID(recoveryPatchSourceAuditIDFilter) {
		return Failure(tool, startedAt, "validation_failed", "audit.query recoveryPatchSourceAuditId is invalid.", "Use an audit id returned by auditSummary.auditId or sourceAuditId.", JSONObject{"filterName": "recoveryPatchSourceAuditId", "recoveryPatchSourceAuditIdLength": len(recoveryPatchSourceAuditIDFilter)}, false)
	}
	if outcomeFilter != "" && outcomeFilter != "success" && outcomeFilter != "failure" {
		return Failure(tool, startedAt, "validation_failed", "audit.query outcome is invalid.", "Use outcome=success or outcome=failure.", JSONObject{"outcome": outcomeFilter}, false)
	}
	var sinceTime *time.Time
	if since != "" {
		parsed, err := time.Parse(time.RFC3339Nano, since)
		if err != nil {
			return Failure(tool, startedAt, "validation_failed", "audit.query since must be an ISO timestamp.", "Use an ISO timestamp such as 2026-05-30T00:00:00.000Z.", JSONObject{"sinceLength": len(since), "sincePreview": previewString(since, 80)}, false)
		}
		sinceTime = &parsed
	}
	if includeSummary && auditID == "" {
		return Failure(tool, startedAt, "validation_failed", "audit.query includeSummary requires auditId.", "Query a specific auditId before requesting the stored compact summary.", JSONObject{"includeSummary": includeSummary, "nextInputPath": "auditId", "nextInputFeasible": false}, false)
	}

	auditDir := filepath.Join(runtimeDir(runtime.env), "audit")
	filters := JSONObject{
		"auditId":                    auditID,
		"planId":                     planIDFilter,
		"idempotencyKey":             idempotencyKeyFilter,
		"sourceAuditId":              sourceAuditIDFilter,
		"recoveryPatchSourceAuditId": recoveryPatchSourceAuditIDFilter,
		"action":                     actionFilter,
		"outcome":                    outcomeFilter,
		"since":                      nil,
	}
	if since != "" {
		filters["since"] = since
	}

	auditDirPresent := true
	scannedCount := 0
	invalidRecordCount := 0
	unreadableRecordCount := 0
	candidateFiles := []string{}

	if auditID != "" {
		candidateFiles = []string{filepath.Join(auditDir, auditID+".json")}
	} else {
		entries, err := os.ReadDir(auditDir)
		if err != nil {
			if os.IsNotExist(err) {
				auditDirPresent = false
			} else {
				return Failure(tool, startedAt, "provider_unavailable", "audit.query could not read the audit directory.", "Check WINDOWS_CONTROL_MCP_RUNTIME_DIR permissions.", JSONObject{"provider": "audit", "auditDirPresent": false}, true)
			}
		} else {
			candidates := []auditCandidate{}
			for _, entry := range entries {
				if entry.IsDir() || !strings.HasSuffix(entry.Name(), ".json") {
					continue
				}
				info, err := entry.Info()
				if err != nil {
					unreadableRecordCount += 1
					continue
				}
				candidates = append(candidates, auditCandidate{file: filepath.Join(auditDir, entry.Name()), mtimeMs: info.ModTime().UnixMilli()})
			}
			sort.Slice(candidates, func(left int, right int) bool {
				return candidates[left].mtimeMs > candidates[right].mtimeMs
			})
			if len(candidates) > maxScan {
				candidates = candidates[:maxScan]
			}
			for _, candidate := range candidates {
				candidateFiles = append(candidateFiles, candidate.file)
			}
		}
	}

	auditRecords := []JSONObject{}
	for _, file := range candidateFiles {
		if len(auditRecords) >= limit {
			break
		}
		content, err := os.ReadFile(file)
		if err != nil {
			if auditID != "" && os.IsNotExist(err) {
				scannedCount += 1
			} else if os.IsNotExist(err) {
				unreadableRecordCount += 1
			} else {
				invalidRecordCount += 1
			}
			continue
		}
		var raw map[string]any
		if err := json.Unmarshal(content, &raw); err != nil {
			invalidRecordCount += 1
			continue
		}
		record := JSONObject(raw)
		scannedCount += 1
		if !auditRecordMatches(record, auditID, planIDFilter, idempotencyKeyFilter, sourceAuditIDFilter, recoveryPatchSourceAuditIDFilter, actionFilter, outcomeFilter, sinceTime) {
			continue
		}
		auditRecords = append(auditRecords, compactAuditRecord(record, includeSummary))
	}

	sort.Slice(auditRecords, func(left int, right int) bool {
		return parseAuditCreatedAt(auditRecords[left]).After(parseAuditCreatedAt(auditRecords[right]))
	})
	createdAts := []string{}
	for _, record := range auditRecords {
		if createdAt := stringValue(record["createdAt"], ""); createdAt != "" {
			createdAts = append(createdAts, createdAt)
		}
	}
	var latestCreatedAt any
	var oldestCreatedAt any
	if len(createdAts) > 0 {
		latestCreatedAt = createdAts[0]
		oldestCreatedAt = createdAts[len(createdAts)-1]
	}

	warnings := []string{}
	if invalidRecordCount > 0 {
		warnings = append(warnings, "Skipped invalid audit record(s).")
	}
	if unreadableRecordCount > 0 {
		warnings = append(warnings, "Skipped unreadable audit record(s).")
	}

	return Success(tool, startedAt, JSONObject{
		"auditDirPresent":       auditDirPresent,
		"auditDir":              auditDir,
		"filters":               filters,
		"limit":                 limit,
		"maxScan":               maxScan,
		"includeSummary":        includeSummary,
		"scannedCount":          scannedCount,
		"invalidRecordCount":    invalidRecordCount,
		"unreadableRecordCount": unreadableRecordCount,
		"auditRecordCount":      len(auditRecords),
		"latestCreatedAt":       latestCreatedAt,
		"oldestCreatedAt":       oldestCreatedAt,
		"auditRecords":          auditRecords,
	}, JSONObject{
		"provider":              "audit",
		"warnings":              warnings,
		"auditDirPresent":       auditDirPresent,
		"limit":                 limit,
		"maxScan":               maxScan,
		"includeSummary":        includeSummary,
		"scannedCount":          scannedCount,
		"invalidRecordCount":    invalidRecordCount,
		"unreadableRecordCount": unreadableRecordCount,
		"auditRecordCount":      len(auditRecords),
		"automationProfile":     ResolveAutomationProfile(runtime.env),
	})
}

func isSafeAuditID(value string) bool {
	if !strings.HasPrefix(value, "audit_") || len(value) == len("audit_") {
		return false
	}
	for _, ch := range value[len("audit_"):] {
		if (ch >= 'A' && ch <= 'Z') || (ch >= 'a' && ch <= 'z') || (ch >= '0' && ch <= '9') || ch == '_' || ch == '-' {
			continue
		}
		return false
	}
	return true
}

func auditRecordMatches(record JSONObject, auditID string, planID string, idempotencyKey string, sourceAuditID string, recoveryPatchSourceAuditID string, action string, outcome string, sinceTime *time.Time) bool {
	if auditID != "" && stringValue(record["id"], "") != auditID {
		return false
	}
	if planID != "" && auditRecordPlanID(record) != planID {
		return false
	}
	if idempotencyKey != "" && auditRecordSummaryString(record, "idempotencyKey") != idempotencyKey {
		return false
	}
	if sourceAuditID != "" && auditRecordSummaryString(record, "sourceAuditId") != sourceAuditID {
		return false
	}
	if recoveryPatchSourceAuditID != "" && auditRecordSummaryString(record, "recoveryPatchSourceAuditId") != recoveryPatchSourceAuditID {
		return false
	}
	if action != "" && stringValue(record["action"], "") != action {
		return false
	}
	if outcome != "" && auditRecordOutcome(record) != outcome {
		return false
	}
	if sinceTime != nil {
		createdAt, err := time.Parse(time.RFC3339Nano, stringValue(record["createdAt"], ""))
		if err != nil || createdAt.Before(*sinceTime) {
			return false
		}
	}
	return true
}

func compactAuditRecord(record JSONObject, includeSummary bool) JSONObject {
	summary := objectOrEmpty(record["summary"])
	auditSummary := objectOrEmpty(summary["auditSummary"])
	reason := stringValue(record["reason"], "")
	compact := JSONObject{
		"auditId":    stringValue(record["id"], ""),
		"createdAt":  stringValue(record["createdAt"], ""),
		"action":     stringValue(record["action"], ""),
		"capability": stringValue(record["capability"], ""),
		"profile":    stringValue(record["profile"], ""),
		"outcome":    auditRecordOutcome(record),
	}
	for _, key := range []string{"planId", "expectedPlanId", "idempotencyKey", "sourceAuditId", "recoveryPatchSourceAuditId", "planAccepted", "stepsRun", "stoppedAt", "errorCode", "exitCode", "timedOut", "stdoutBytes", "stderrBytes", "shell"} {
		if value, ok := summary[key]; ok {
			compact[key] = value
		}
	}
	if auditReason := stringValue(auditSummary["reason"], ""); auditReason != "" {
		compact["auditReason"] = auditReason
	}
	if reason != "" {
		compact["reasonLength"] = len(reason)
		compact["reasonPreview"] = previewString(reason, 80)
	}
	if includeSummary {
		compact["summary"] = summary
	}
	return compact
}

func auditRecordOutcome(record JSONObject) string {
	summary := objectOrEmpty(record["summary"])
	auditSummary := objectOrEmpty(summary["auditSummary"])
	if outcome := stringValue(summary["outcome"], stringValue(auditSummary["outcome"], "")); outcome != "" {
		return outcome
	}
	if exitCode, ok := numericValue(summary["exitCode"]); ok {
		if exitCode == 0 {
			return "success"
		}
		return "failure"
	}
	if stringValue(summary["errorCode"], "") != "" {
		return "failure"
	}
	return "unknown"
}

func auditRecordPlanID(record JSONObject) string {
	return stringValue(objectOrEmpty(record["summary"])["planId"], "")
}

func auditRecordSummaryString(record JSONObject, key string) string {
	return stringValue(objectOrEmpty(record["summary"])[key], "")
}

func objectOrEmpty(value any) JSONObject {
	if object, ok := asObject(value); ok {
		return object
	}
	return JSONObject{}
}

func numericValue(value any) (float64, bool) {
	switch typed := value.(type) {
	case int:
		return float64(typed), true
	case int64:
		return float64(typed), true
	case float64:
		return typed, true
	case json.Number:
		parsed, err := typed.Float64()
		return parsed, err == nil
	default:
		return 0, false
	}
}

func parseAuditCreatedAt(record JSONObject) time.Time {
	parsed, err := time.Parse(time.RFC3339Nano, stringValue(record["createdAt"], ""))
	if err != nil {
		return time.Time{}
	}
	return parsed
}

func previewString(value string, limit int) string {
	if len(value) <= limit {
		return value
	}
	return value[:limit]
}
