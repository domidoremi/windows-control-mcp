import type { JsonObject } from "./types.js";

export type AuditRecordFilters = {
  auditId: string;
  planId: string;
  idempotencyKey: string;
  sourceAuditId: string;
  recoveryPatchSourceAuditId: string;
  action: string;
  outcome: string;
  sinceMs: number | null;
};

function asObject(value: unknown): JsonObject {
  return value && typeof value === "object" && !Array.isArray(value) ? value as JsonObject : {};
}

function asString(value: unknown, fallback = ""): string {
  return typeof value === "string" ? value : fallback;
}

export function isSafeAuditId(value: string): boolean {
  return /^audit_[A-Za-z0-9_-]+$/.test(value);
}

export function auditRecordOutcome(record: JsonObject): string {
  const summary = asObject(record.summary);
  const auditSummary = asObject(summary.auditSummary);
  const outcome = asString(summary.outcome, asString(auditSummary.outcome));
  if (outcome) {
    return outcome;
  }
  if (typeof summary.exitCode === "number") {
    return summary.exitCode === 0 ? "success" : "failure";
  }
  if (typeof summary.errorCode === "string" && summary.errorCode.length > 0) {
    return "failure";
  }
  return "unknown";
}

export function auditRecordPlanId(record: JsonObject): string {
  return asString(asObject(record.summary).planId);
}

export function auditRecordSummaryString(record: JsonObject, key: string): string {
  return asString(asObject(record.summary)[key]);
}

export function auditRecordMatches(record: JsonObject, filters: AuditRecordFilters): boolean {
  if (filters.auditId && asString(record.id) !== filters.auditId) {
    return false;
  }
  if (filters.planId && auditRecordPlanId(record) !== filters.planId) {
    return false;
  }
  if (filters.idempotencyKey && auditRecordSummaryString(record, "idempotencyKey") !== filters.idempotencyKey) {
    return false;
  }
  if (filters.sourceAuditId && auditRecordSummaryString(record, "sourceAuditId") !== filters.sourceAuditId) {
    return false;
  }
  if (filters.recoveryPatchSourceAuditId && auditRecordSummaryString(record, "recoveryPatchSourceAuditId") !== filters.recoveryPatchSourceAuditId) {
    return false;
  }
  if (filters.action && asString(record.action) !== filters.action) {
    return false;
  }
  if (filters.outcome && auditRecordOutcome(record) !== filters.outcome) {
    return false;
  }
  if (filters.sinceMs !== null) {
    const createdMs = Date.parse(asString(record.createdAt));
    if (!Number.isFinite(createdMs) || createdMs < filters.sinceMs) {
      return false;
    }
  }
  return true;
}

export function compactAuditRecord(record: JsonObject, includeSummary: boolean): JsonObject {
  const summary = asObject(record.summary);
  const auditSummary = asObject(summary.auditSummary);
  const reason = asString(record.reason);
  const compact: JsonObject = {
    auditId: asString(record.id),
    createdAt: asString(record.createdAt),
    action: asString(record.action),
    capability: asString(record.capability),
    profile: asString(record.profile),
    outcome: auditRecordOutcome(record)
  };
  for (const key of ["planId", "expectedPlanId", "idempotencyKey", "sourceAuditId", "recoveryPatchSourceAuditId", "planAccepted", "stepsRun", "stoppedAt", "errorCode", "exitCode", "timedOut", "stdoutBytes", "stderrBytes", "shell"]) {
    if (key in summary) {
      compact[key] = summary[key];
    }
  }
  if (typeof auditSummary.reason === "string") {
    compact.auditReason = auditSummary.reason;
  }
  if (reason.length > 0) {
    compact.reasonLength = reason.length;
    compact.reasonPreview = reason.slice(0, 80);
  }
  if (includeSummary) {
    compact.summary = summary;
  }
  return compact;
}
