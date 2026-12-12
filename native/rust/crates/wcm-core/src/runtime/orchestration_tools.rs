use serde_json::{Value, json};

use crate::admin::create_admin_request;
use crate::catalog::{is_trusted_full_auto, resolve_automation_profile};
use crate::audit::{query_audit_records, write_audit_record};
use crate::exec::run_argv_command;
use crate::plan::{build_automation_plan, build_workflow_plan, plan_diff};
use crate::providers::{dom, maa};
use crate::result::{failure, success};
use crate::types::{JsonObject, ToolDefinition};

use super::{
    AUTOMATION_STEP_REPLAY_PREFIX, CompletedIdempotencyRecord, Runtime, WORKFLOW_RUN_REPLAY_PREFIX,
};
impl Runtime {
    pub(super) fn dom_find(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        self.resolve_dom_target(tool, started_at, args)
    }

    pub(super) fn resolve_dom_target(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        query: &JsonObject,
    ) -> JsonObject {
        match dom::dom_find(&self.env, query) {
            Ok(payload) => {
                let target = payload
                    .get("target")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let target_id = target
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if !target_id.is_empty() {
                    self.set_target(target_id.clone(), target.clone());
                }
                let mut data = JsonObject::new();
                data.insert("targetId".to_string(), json!(target_id));
                data.insert("kind".to_string(), json!("dom"));
                data.insert("target".to_string(), Value::Object(target));
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("dom"));
                ev.insert("route".to_string(), json!("dom"));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                success(tool, started_at, data, ev)
            }
            Err(err) => {
                let mut ev = err.payload.clone();
                ev.insert("provider".to_string(), json!("dom"));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                failure(
                    tool,
                    started_at,
                    &err.code,
                    err.message,
                    "Configure WINDOWS_CONTROL_MCP_DOM_CDP_URL on loopback and verify the target selector.",
                    ev,
                    true,
                )
            }
        }
    }

    pub(super) fn maa_run(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        if !is_trusted_full_auto(&self.env) {
            let has_impact = args
                .get("expectedImpact")
                .and_then(Value::as_array)
                .is_some_and(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|i| i == "maaPipelineTask" || i == "appAutomation")
                });
            if !has_impact {
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("maa"));
                ev.insert(
                    "requiredImpact".to_string(),
                    json!(["maaPipelineTask", "appAutomation"]),
                );
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                return failure(
                    tool,
                    started_at,
                    "intrusive_ack_required",
                    "maa.run requires expectedImpact to include maaPipelineTask or appAutomation.",
                    "Add the required expectedImpact after reviewing the automation scope.",
                    ev,
                    true,
                );
            }
        }
        match maa::maa_run_pipeline(args, &self.env) {
            Ok(pipeline) => {
                let mut audit_rec = JsonObject::new();
                audit_rec.insert("action".to_string(), json!(tool.name));
                audit_rec.insert("capability".to_string(), json!(tool.capability));
                audit_rec.insert(
                    "profile".to_string(),
                    json!(resolve_automation_profile(&self.env)),
                );
                audit_rec.insert("summary".to_string(), Value::Object(pipeline.clone()));
                let audit_id = write_audit_record(&self.env, audit_rec)
                    .ok()
                    .and_then(|r| r.get("auditId").and_then(Value::as_str).map(ToString::to_string));
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("maa"));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                if let Some(id) = audit_id {
                    ev.insert("auditId".to_string(), json!(id));
                }
                success(tool, started_at, pipeline, ev)
            }
            Err(err) => {
                let mut ev = err.payload.clone();
                ev.insert("provider".to_string(), json!("maa"));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                failure(
                    tool,
                    started_at,
                    &err.code,
                    err.message,
                    "Use a safe Maa pipeline and provide a valid windowHandleHash when executing.",
                    ev,
                    true,
                )
            }
        }
    }

    pub(super) fn exec_run(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        if let Some(blocked) = self.intrusive_action_preflight(tool, started_at, args) {
            return blocked;
        }
        match run_argv_command(args) {
            Ok(data) => {
                let mut audit_rec = JsonObject::new();
                audit_rec.insert("action".to_string(), json!(tool.name));
                audit_rec.insert("capability".to_string(), json!(tool.capability));
                audit_rec.insert(
                    "profile".to_string(),
                    json!(resolve_automation_profile(&self.env)),
                );
                audit_rec.insert("summary".to_string(), json!({ "exitCode": data.get("exitCode") }));
                let audit_id = write_audit_record(&self.env, audit_rec)
                    .ok()
                    .and_then(|r| r.get("auditId").and_then(Value::as_str).map(ToString::to_string));
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("exec"));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                if let Some(id) = audit_id {
                    ev.insert("auditId".to_string(), json!(id));
                }
                success(tool, started_at, data, ev)
            }
            Err((code, msg)) => {
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("exec"));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                failure(tool, started_at, &code, msg, "Verify argv and cwd, then retry.", ev, true)
            }
        }
    }

    pub(super) fn admin_request(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        if let Some(blocked) = self.intrusive_action_preflight(tool, started_at, args) {
            return blocked;
        }
        match create_admin_request(&self.env, args) {
            Ok(data) => {
                let mut audit_rec = JsonObject::new();
                audit_rec.insert("action".to_string(), json!(tool.name));
                audit_rec.insert("capability".to_string(), json!(tool.capability));
                audit_rec.insert(
                    "profile".to_string(),
                    json!(resolve_automation_profile(&self.env)),
                );
                audit_rec.insert("summary".to_string(), Value::Object(data.clone()));
                let audit_id = write_audit_record(&self.env, audit_rec)
                    .ok()
                    .and_then(|r| r.get("auditId").and_then(Value::as_str).map(ToString::to_string));
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("admin-broker"));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                if let Some(id) = audit_id {
                    ev.insert("auditId".to_string(), json!(id));
                }
                success(tool, started_at, data, ev)
            }
            Err((code, msg)) => {
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("admin-broker"));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                failure(
                    tool,
                    started_at,
                    &code,
                    msg,
                    "Check WINDOWS_CONTROL_MCP_RUNTIME_DIR permissions and arguments.",
                    ev,
                    true,
                )
            }
        }
    }

    pub(super) fn audit_query(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        let data = query_audit_records(&self.env, args);
        let mut ev = JsonObject::new();
        ev.insert("provider".to_string(), json!("audit"));
        ev.insert("nativeRuntime".to_string(), json!("rust"));
        success(tool, started_at, data, ev)
    }

    pub(super) fn automation_step(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let plan = match build_automation_plan(args) {
            Ok(p) => p,
            Err(msg) => return self.validation_failure(tool, started_at, &msg),
        };
        if plan.planned_steps > plan.max_steps || plan.planned_screenshots > plan.max_screenshots {
            let mut ev = JsonObject::new();
            ev.insert("planId".to_string(), json!(plan.current_plan_id));
            ev.insert("nativeRuntime".to_string(), json!("rust"));
            return failure(
                tool,
                started_at,
                "budget_exceeded",
                "automation.step plan exceeded maxSteps or maxScreenshots budget.",
                "Adjust budget.maxSteps or budget.maxScreenshots and retry.",
                ev,
                true,
            );
        }

        let dry_run = args.get("dryRun").and_then(Value::as_bool).unwrap_or(false);
        let expected_plan_id = args
            .get("expectedPlanId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let idempotency_key = args
            .get("idempotencyKey")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();

        if !expected_plan_id.is_empty() && expected_plan_id != plan.current_plan_id {
            let diff = plan_diff(
                "changed",
                tool.name,
                &plan.current_plan_id,
                expected_plan_id,
                idempotency_key,
                &plan.planned_tools,
                &plan.plan_input_fields,
                "expectedPlanId",
                "expectedPlanId",
                json!(plan.current_plan_id),
                true,
            );
            let mut ev = JsonObject::new();
            ev.insert("planId".to_string(), json!(plan.current_plan_id));
            ev.insert("planDiff".to_string(), Value::Object(diff));
            ev.insert("nativeRuntime".to_string(), json!("rust"));
            return failure(
                tool,
                started_at,
                "validation_failed",
                "expectedPlanId does not match the current automation.step planId.",
                "Update expectedPlanId to the current planId from dryRun and retry.",
                ev,
                true,
            );
        }

        if dry_run {
            let diff = plan_diff(
                if expected_plan_id.is_empty() {
                    "baseline"
                } else {
                    "matched"
                },
                tool.name,
                &plan.current_plan_id,
                expected_plan_id,
                idempotency_key,
                &plan.planned_tools,
                &plan.plan_input_fields,
                "dryRun",
                "expectedPlanId",
                json!(plan.current_plan_id),
                true,
            );
            let mut data = JsonObject::new();
            data.insert("dryRun".to_string(), json!(true));
            data.insert("planId".to_string(), json!(plan.current_plan_id));
            data.insert("plannedTools".to_string(), json!(plan.planned_tools));
            data.insert(
                "steps".to_string(),
                Value::Array(
                    plan.planned_step_results
                        .into_iter()
                        .map(Value::Object)
                        .collect(),
                ),
            );
            let mut ev = JsonObject::new();
            ev.insert("planDiff".to_string(), Value::Object(diff));
            ev.insert("nativeRuntime".to_string(), json!("rust"));
            return success(tool, started_at, data, ev);
        }

        if !idempotency_key.is_empty() {
            let replay_key = format!("{AUTOMATION_STEP_REPLAY_PREFIX}{idempotency_key}");
            if let Some(record) = self.get_completed_idempotency_record(&replay_key) {
                if record.plan_id != plan.current_plan_id {
                    let mut ev = JsonObject::new();
                    ev.insert("planId".to_string(), json!(plan.current_plan_id));
                    ev.insert("recordedPlanId".to_string(), json!(record.plan_id));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    return failure(
                        tool,
                        started_at,
                        "validation_failed",
                        "idempotencyKey was already used for a different automation.step plan.",
                        "Use a new idempotencyKey for the updated plan.",
                        ev,
                        true,
                    );
                }
                let mut data = record.data;
                data.insert("replayed".to_string(), json!(true));
                let mut ev = JsonObject::new();
                ev.insert("replayed".to_string(), json!(true));
                ev.insert("planId".to_string(), json!(plan.current_plan_id));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                return success(tool, started_at, data, ev);
            }
        }

        // Execute resolve -> action
        let resolve_args = args.get("resolve").cloned().unwrap_or_else(|| json!({}));
        let resolve_res = self.run_tool("target.resolve", &resolve_args);
        if resolve_res.get("ok") != Some(&json!(true)) {
            let mut ev = automation_step_stage_evidence(
                &plan.current_plan_id,
                &resolve_res,
                None,
            );
            ev.insert("failedStep".to_string(), json!("target.resolve"));
            let code = resolve_res
                .get("error")
                .and_then(|e| e.get("code"))
                .and_then(Value::as_str)
                .unwrap_or("target_not_found");
            return failure(
                tool,
                started_at,
                code,
                "automation.step target.resolve failed.",
                "Inspect resolveResult.error and resolveResult.evidence before retrying; the action was not executed.",
                ev,
                true,
            );
        }
        let target_id = resolve_res
            .get("data")
            .and_then(|d| d.get("targetId"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        let mut action_call = args
            .get("action")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        action_call.remove("type");
        action_call.insert("targetId".to_string(), json!(target_id));
        let action_res = self.run_tool(&plan.action_tool_name, &Value::Object(action_call));
        if action_res.get("ok") != Some(&json!(true)) {
            let code = action_res
                .get("error")
                .and_then(|e| e.get("code"))
                .and_then(Value::as_str)
                .unwrap_or("internal_error");
            let mut ev = automation_step_stage_evidence(
                &plan.current_plan_id,
                &resolve_res,
                Some(&action_res),
            );
            ev.insert("failedStep".to_string(), json!(plan.action_tool_name));
            return failure(
                tool,
                started_at,
                code,
                format!("automation.step {} failed.", plan.action_tool_name),
                "Inspect actionResult.error and both stage receipts; check recorded dispatch before retrying.",
                ev,
                true,
            );
        }

        let mut data = JsonObject::new();
        data.insert("planId".to_string(), json!(plan.current_plan_id));
        data.insert("actionType".to_string(), json!(plan.action_type));
        data.insert("targetId".to_string(), json!(target_id));
        data.insert("replayed".to_string(), json!(false));
        data.insert("stepsRun".to_string(), json!(2));

        if !idempotency_key.is_empty() {
            let replay_key = format!("{AUTOMATION_STEP_REPLAY_PREFIX}{idempotency_key}");
            self.remember_completed_idempotency_record(
                replay_key,
                CompletedIdempotencyRecord {
                    plan_id: plan.current_plan_id.clone(),
                    data: data.clone(),
                    source_audit_id: String::new(),
                },
            );
        }
        let ev = automation_step_stage_evidence(
            &plan.current_plan_id,
            &resolve_res,
            Some(&action_res),
        );
        success(tool, started_at, data, ev)
    }

    pub(super) fn workflow_run(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        let plan = match build_workflow_plan(args) {
            Ok(p) => p,
            Err(msg) => return self.validation_failure(tool, started_at, &msg),
        };
        let dry_run = args.get("dryRun").and_then(Value::as_bool).unwrap_or(false);
        let expected_plan_id = args
            .get("expectedPlanId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let idempotency_key = args
            .get("idempotencyKey")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let patch_source_audit_id = args
            .get("recoveryPatchSourceAuditId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();

        if !expected_plan_id.is_empty() && expected_plan_id != plan.current_plan_id {
            let diff = plan_diff(
                "changed",
                tool.name,
                &plan.current_plan_id,
                expected_plan_id,
                idempotency_key,
                &plan.planned_tools,
                &plan.plan_input_fields,
                "expectedPlanId",
                "expectedPlanId",
                json!(plan.current_plan_id),
                true,
            );
            let mut ev = JsonObject::new();
            ev.insert("planId".to_string(), json!(plan.current_plan_id));
            ev.insert("planDiff".to_string(), Value::Object(diff));
            ev.insert("nativeRuntime".to_string(), json!("rust"));
            return failure(
                tool,
                started_at,
                "validation_failed",
                "expectedPlanId does not match the current workflow.run planId.",
                "Refresh expectedPlanId from dryRun and retry.",
                ev,
                true,
            );
        }

        if dry_run {
            let mut data = JsonObject::new();
            data.insert("dryRun".to_string(), json!(true));
            data.insert("planId".to_string(), json!(plan.current_plan_id));
            data.insert("plannedTools".to_string(), json!(plan.planned_tools));
            data.insert(
                "appliedRecoveryPatchCount".to_string(),
                json!(plan.applied_patch_count),
            );
            let mut ev = JsonObject::new();
            ev.insert("planId".to_string(), json!(plan.current_plan_id));
            ev.insert("nativeRuntime".to_string(), json!("rust"));
            return success(tool, started_at, data, ev);
        }

        if !idempotency_key.is_empty() {
            let replay_key = format!("{WORKFLOW_RUN_REPLAY_PREFIX}{idempotency_key}");
            if let Some(record) = self.get_completed_idempotency_record(&replay_key) {
                if record.plan_id != plan.current_plan_id {
                    let mut ev = JsonObject::new();
                    ev.insert("planId".to_string(), json!(plan.current_plan_id));
                    ev.insert("recordedPlanId".to_string(), json!(record.plan_id));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    return failure(
                        tool,
                        started_at,
                        "validation_failed",
                        "idempotencyKey was already used for a different workflow.run plan.",
                        "Use a new idempotencyKey for the updated workflow.",
                        ev,
                        true,
                    );
                }
                let mut data = record.data;
                data.insert("replayed".to_string(), json!(true));
                let mut ev = JsonObject::new();
                ev.insert("replayed".to_string(), json!(true));
                ev.insert("sourceAuditId".to_string(), json!(record.source_audit_id));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                return success(tool, started_at, data, ev);
            }
        }

        let mut step_results: Vec<Value> = Vec::with_capacity(plan.steps.len());
        let mut step_receipts = JsonObject::new();
        for (idx, step) in plan.steps.iter().enumerate() {
            let step_res = self.run_tool(&step.tool, &Value::Object(step.arguments.clone()));
            let ok = step_res.get("ok") == Some(&json!(true));
            step_receipts.insert(
                idx.to_string(),
                workflow_step_receipt(idx, &step.tool, &step_res),
            );
            step_results.push(json!({
                "index": idx,
                "tool": step.tool,
                "ok": ok,
            }));
            if !ok {
                let code = step_res
                    .get("error")
                    .and_then(|e| e.get("code"))
                    .and_then(Value::as_str)
                    .unwrap_or("internal_error");
                let mut audit_rec = JsonObject::new();
                audit_rec.insert("action".to_string(), json!(tool.name));
                audit_rec.insert("capability".to_string(), json!(tool.capability));
                audit_rec.insert(
                    "profile".to_string(),
                    json!(resolve_automation_profile(&self.env)),
                );
                audit_rec.insert("outcome".to_string(), json!("failure"));
                audit_rec.insert("planId".to_string(), json!(plan.current_plan_id));
                if !idempotency_key.is_empty() {
                    audit_rec.insert("idempotencyKey".to_string(), json!(idempotency_key));
                }
                if !patch_source_audit_id.is_empty() {
                    audit_rec.insert(
                        "recoveryPatchSourceAuditId".to_string(),
                        json!(patch_source_audit_id),
                    );
                }
                let _ = write_audit_record(&self.env, audit_rec);
                let mut ev = workflow_run_evidence(&plan.current_plan_id, step_receipts);
                ev.insert("failedStepIndex".to_string(), json!(idx));
                ev.insert("failedStep".to_string(), json!(step.tool));
                return failure(
                    tool,
                    started_at,
                    code,
                    format!("workflow.run failed at step {idx} ({}).", step.tool),
                    "Inspect evidence.stepReceipts for prior dispatch and the failed step before retrying or supplying recoveryPatches.",
                    ev,
                    true,
                );
            }
        }

        let mut audit_rec = JsonObject::new();
        audit_rec.insert("action".to_string(), json!(tool.name));
        audit_rec.insert("capability".to_string(), json!(tool.capability));
        audit_rec.insert(
            "profile".to_string(),
            json!(resolve_automation_profile(&self.env)),
        );
        audit_rec.insert("outcome".to_string(), json!("success"));
        audit_rec.insert("planId".to_string(), json!(plan.current_plan_id));
        if !idempotency_key.is_empty() {
            audit_rec.insert("idempotencyKey".to_string(), json!(idempotency_key));
        }
        if !patch_source_audit_id.is_empty() {
            audit_rec.insert(
                "recoveryPatchSourceAuditId".to_string(),
                json!(patch_source_audit_id),
            );
        }
        let audit_id = write_audit_record(&self.env, audit_rec)
            .ok()
            .and_then(|r| r.get("auditId").and_then(Value::as_str).map(ToString::to_string))
            .unwrap_or_default();

        let mut data = JsonObject::new();
        data.insert("planId".to_string(), json!(plan.current_plan_id));
        data.insert("stepsRun".to_string(), json!(step_results.len()));
        data.insert("steps".to_string(), Value::Array(step_results));
        data.insert("replayed".to_string(), json!(false));
        data.insert("auditId".to_string(), json!(audit_id));

        if !idempotency_key.is_empty() {
            let replay_key = format!("{WORKFLOW_RUN_REPLAY_PREFIX}{idempotency_key}");
            self.remember_completed_idempotency_record(
                replay_key,
                CompletedIdempotencyRecord {
                    plan_id: plan.current_plan_id.clone(),
                    data: data.clone(),
                    source_audit_id: audit_id.clone(),
                },
            );
        }
        let mut ev = workflow_run_evidence(&plan.current_plan_id, step_receipts);
        ev.insert("auditId".to_string(), json!(audit_id));
        success(tool, started_at, data, ev)
    }
}

fn workflow_step_receipt(index: usize, tool: &str, result: &JsonObject) -> Value {
    // Filter before cloning: large screenshot data must not be copied into workflow evidence.
    let result = result
        .iter()
        .filter(|(key, _)| key.as_str() != "data")
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let mut receipt = JsonObject::new();
    receipt.insert("index".to_string(), json!(index));
    receipt.insert("tool".to_string(), json!(tool));
    receipt.insert("result".to_string(), Value::Object(result));
    Value::Object(receipt)
}

fn workflow_run_evidence(plan_id: &str, step_receipts: JsonObject) -> JsonObject {
    let mut evidence = JsonObject::new();
    evidence.insert("planId".to_string(), json!(plan_id));
    evidence.insert("nativeRuntime".to_string(), json!("rust"));
    evidence.insert("stepsRun".to_string(), json!(step_receipts.len()));
    // Numeric object keys survive summary formatting; object arrays only retain a count.
    evidence.insert("stepReceipts".to_string(), Value::Object(step_receipts));
    evidence.insert("verified".to_string(), json!(false));
    evidence
}

fn automation_step_stage_evidence(
    plan_id: &str,
    resolve_result: &JsonObject,
    action_result: Option<&JsonObject>,
) -> JsonObject {
    let mut evidence = JsonObject::new();
    evidence.insert("planId".to_string(), json!(plan_id));
    evidence.insert("nativeRuntime".to_string(), json!("rust"));
    // Keep stage endpoints separate; later action safety must not replace resolve observations.
    evidence.insert("resolveResult".to_string(), Value::Object(resolve_result.clone()));
    evidence.insert("actionAttempted".to_string(), json!(action_result.is_some()));
    if let Some(result) = action_result {
        evidence.insert("actionResult".to_string(), Value::Object(result.clone()));
    } else {
        // The action was skipped; resolve may already have changed the window state.
        evidence.insert("dispatched".to_string(), json!(false));
    }
    evidence
}

#[cfg(test)]
mod tests {
    use crate::result::summarize_evidence;

    use super::*;

    #[test]
    fn step_evidence_keeps_resolve_wake_when_action_fails() {
        let resolve = json!({
            "ok": true,
            "data": { "targetId": "synthetic-target", "pngBase64": "p".repeat(256) },
            "evidence": {
                "route": "image-template", "captureRoute": "wgc",
                "windowHandleHash": "synthetic-window", "windowStateChanged": true,
                "minimizedStrategy": "background_wake", "minimizedWakeApplied": true,
                "foregroundPreserved": false, "cursorPreserved": null,
                "backgroundSafe": false, "verified": false,
                "wgcCleanup": {
                    "apiAcknowledged": true, "resourceReleaseVerified": false,
                    "errors": ["synthetic cleanup failure"]
                }
            }
        }).as_object().unwrap().clone();
        let action = json!({
            "ok": false,
            "error": { "code": "internal_error", "message": "synthetic action failure" },
            "data": { "actionStarted": false },
            "evidence": {
                "route": "uia", "dispatched": false,
                "foregroundPreserved": true, "cursorPreserved": true, "backgroundSafe": true,
                "wgcCleanup": { "apiAcknowledged": true, "resourceReleaseVerified": true }
            }
        }).as_object().unwrap().clone();
        let evidence = automation_step_stage_evidence("synthetic-plan", &resolve, Some(&action));
        assert_eq!(evidence["resolveResult"], Value::Object(resolve));
        assert_eq!(evidence["actionResult"], Value::Object(action));
        assert_eq!(evidence["actionAttempted"], json!(true));
        for field in ["foregroundPreserved", "cursorPreserved", "backgroundSafe", "verified", "pngBase64"] {
            assert!(evidence.get(field).is_none(), "{field} must remain stage-scoped");
        }
        let summary = summarize_evidence(Some(&Value::Object(evidence)));
        let resolve_summary = &summary["resolveResult"];
        assert_eq!(resolve_summary["ok"], json!(true));
        assert_eq!(resolve_summary["evidence"]["route"], json!("image-template"));
        assert_eq!(resolve_summary["evidence"]["captureRoute"], json!("wgc"));
        assert_eq!(resolve_summary["evidence"]["minimizedWakeApplied"], json!(true));
        assert_eq!(resolve_summary["evidence"]["foregroundPreserved"], json!(false));
        assert_eq!(resolve_summary["evidence"]["cursorPreserved"], Value::Null);
        assert_eq!(resolve_summary["evidence"]["backgroundSafe"], json!(false));
        assert_eq!(resolve_summary["evidence"]["wgcCleanup"]["resourceReleaseVerified"], json!(false));
        assert_eq!(resolve_summary["evidence"]["wgcCleanup"]["errorsCount"], json!(1));
        assert!(resolve_summary["data"].get("pngBase64").is_none());
        assert_eq!(resolve_summary["data"]["pngBase64Length"], json!(256));
        assert_eq!(summary["actionResult"]["ok"], json!(false));
        assert_eq!(summary["actionResult"]["error"]["code"], json!("internal_error"));
        assert_eq!(summary["actionResult"]["evidence"]["foregroundPreserved"], json!(true));
        assert_eq!(summary["actionResult"]["evidence"]["wgcCleanup"]["resourceReleaseVerified"], json!(true));
    }

    #[test]
    fn step_evidence_keeps_native_and_budget_resolve_failures() {
        for (code, kind, foreground) in [
            ("internal_error", "Native", json!(false)),
            ("budget_exceeded", "Budget", Value::Null),
        ] {
            let resolve = json!({
                "ok": false,
                "error": {
                    "code": code, "message": "synthetic capture failure",
                    "detail": { "kind": kind }, "recoverable": false
                },
                "data": { "captureProduced": false },
                "evidence": {
                    "route": "image-template", "captureRoute": "wgc",
                    "windowHandleHash": "synthetic-window", "windowStateChanged": true,
                    "minimizedWakeApplied": true, "captureAttempted": true,
                    "foregroundPreserved": foreground.clone(), "cursorPreserved": null,
                    "backgroundSafe": false, "verified": false,
                    "wgcCleanup": {
                        "apiAcknowledged": true, "resourceReleaseVerified": false,
                        "errors": ["synthetic close failure"]
                    },
                    "ocrCleanup": { "apiAcknowledged": false, "resourceReleaseVerified": null }
                }
            }).as_object().unwrap().clone();
            let evidence = automation_step_stage_evidence("synthetic-plan", &resolve, None);
            assert_eq!(evidence["resolveResult"], Value::Object(resolve));
            assert_eq!(evidence["actionAttempted"], json!(false));
            assert_eq!(evidence["dispatched"], json!(false));
            assert!(evidence.get("actionResult").is_none());
            let summary = summarize_evidence(Some(&Value::Object(evidence)));
            let resolve_summary = &summary["resolveResult"];
            assert_eq!(resolve_summary["ok"], json!(false));
            assert_eq!(resolve_summary["error"]["code"], json!(code));
            assert_eq!(resolve_summary["error"]["detail"]["kind"], json!(kind));
            assert_eq!(resolve_summary["evidence"]["foregroundPreserved"], foreground);
            assert_eq!(resolve_summary["evidence"]["cursorPreserved"], Value::Null);
            assert_eq!(resolve_summary["evidence"]["minimizedWakeApplied"], json!(true));
            assert_eq!(resolve_summary["evidence"]["captureAttempted"], json!(true));
            assert_eq!(resolve_summary["evidence"]["wgcCleanup"]["resourceReleaseVerified"], json!(false));
            assert_eq!(resolve_summary["evidence"]["wgcCleanup"]["errorsCount"], json!(1));
            assert_eq!(resolve_summary["evidence"]["ocrCleanup"]["resourceReleaseVerified"], Value::Null);
            assert_eq!(summary["dispatched"], json!(false));
        }
    }

    #[test]
    fn workflow_receipts_keep_prior_wake_and_failed_dispatch_separate() {
        let resolve = json!({
            "ok": true, "capability": "target.resolve", "provider": "windows-rust",
            "traceId": "synthetic-resolve", "durationMs": 3, "stalenessMs": null,
            "warnings": ["synthetic warning"],
            "data": { "targetId": "synthetic-target", "pngBase64": "p".repeat(512) },
            "evidence": {
                "route": "image-template", "captureRoute": "wgc",
                "windowMinimizedBefore": true, "windowMinimizedAfter": false,
                "windowStateChanged": true, "minimizedWakeApplied": true,
                "foregroundPreserved": false, "cursorPreserved": null,
                "backgroundSafe": false, "verified": false,
                "wgcCleanup": {
                    "apiAcknowledged": true, "resourceReleaseVerified": false,
                    "errors": ["synthetic capture close failure"]
                }
            }
        }).as_object().unwrap().clone();
        let action = json!({
            "ok": false, "capability": "action.click", "provider": "windows-rust",
            "traceId": "synthetic-action", "durationMs": 2, "warnings": [],
            "error": {
                "code": "internal_error", "message": "synthetic late action failure",
                "recoverable": false, "nextAction": "Inspect the receiver state."
            },
            "evidence": {
                "route": "win32-message", "dispatched": true, "messagesAccepted": 1,
                "foregroundPreserved": true, "cursorPreserved": true,
                "backgroundSafe": true, "verified": false,
                "cleanup": { "apiAcknowledged": false, "resourceReleaseVerified": null }
            }
        }).as_object().unwrap().clone();
        let receipts = JsonObject::from_iter([
            ("0".to_string(), workflow_step_receipt(0, "target.resolve", &resolve)),
            ("1".to_string(), workflow_step_receipt(1, "action.click", &action)),
        ]);
        let evidence = workflow_run_evidence("synthetic-workflow", receipts);
        let mut expected_resolve = resolve;
        expected_resolve.remove("data");
        assert_eq!(evidence["stepsRun"], json!(2));
        assert_eq!(evidence["verified"], json!(false));
        assert_eq!(evidence["stepReceipts"]["0"]["index"], json!(0));
        assert_eq!(evidence["stepReceipts"]["0"]["tool"], json!("target.resolve"));
        assert_eq!(evidence["stepReceipts"]["0"]["result"], Value::Object(expected_resolve));
        assert_eq!(evidence["stepReceipts"]["1"]["result"], Value::Object(action));
        for field in ["dispatched", "foregroundPreserved", "cursorPreserved", "backgroundSafe"] {
            assert!(evidence.get(field).is_none(), "{field} must remain step-scoped");
        }
        let summary = summarize_evidence(Some(&Value::Object(evidence)));
        let resolve_summary = &summary["stepReceipts"]["0"]["result"];
        let action_summary = &summary["stepReceipts"]["1"]["result"];
        assert_eq!(summary["stepsRun"], json!(2));
        assert_eq!(summary["verified"], json!(false));
        assert_eq!(resolve_summary["evidence"]["minimizedWakeApplied"], json!(true));
        assert_eq!(resolve_summary["evidence"]["windowStateChanged"], json!(true));
        assert_eq!(resolve_summary["evidence"]["foregroundPreserved"], json!(false));
        assert_eq!(resolve_summary["evidence"]["cursorPreserved"], Value::Null);
        assert_eq!(resolve_summary["evidence"]["wgcCleanup"]["resourceReleaseVerified"], json!(false));
        assert_eq!(action_summary["error"]["code"], json!("internal_error"));
        assert_eq!(action_summary["error"]["recoverable"], json!(false));
        assert_eq!(action_summary["evidence"]["dispatched"], json!(true));
        assert_eq!(action_summary["evidence"]["foregroundPreserved"], json!(true));
        assert_eq!(action_summary["evidence"]["cleanup"]["resourceReleaseVerified"], Value::Null);
        assert!(resolve_summary.get("data").is_none());
    }

    #[test]
    fn workflow_receipts_keep_original_native_and_budget_errors() {
        for (code, kind, foreground) in [
            ("internal_error", "Native", json!(false)),
            ("budget_exceeded", "Budget", Value::Null),
        ] {
            let result = json!({
                "ok": false,
                "error": {
                    "code": code, "message": "synthetic capture failure",
                    "detail": { "kind": kind }, "recoverable": false
                },
                "evidence": {
                    "route": "image-template", "captureRoute": "wgc",
                    "minimizedWakeApplied": true, "captureAttempted": true,
                    "foregroundPreserved": foreground.clone(), "cursorPreserved": null,
                    "windowStateChanged": null, "verified": false,
                    "wgcCleanup": {
                        "apiAcknowledged": true, "resourceReleaseVerified": false,
                        "errors": ["synthetic close failure"]
                    }
                }
            }).as_object().unwrap().clone();
            let receipts = JsonObject::from_iter([
                ("0".to_string(), workflow_step_receipt(0, "target.resolve", &result)),
            ]);
            let evidence = workflow_run_evidence("synthetic-workflow", receipts);
            assert_eq!(evidence["stepReceipts"]["0"]["result"], Value::Object(result));
            assert_eq!(evidence["stepsRun"], json!(1));
            assert_eq!(evidence["verified"], json!(false));
            assert!(evidence.get("dispatched").is_none());
            let summary = summarize_evidence(Some(&Value::Object(evidence)));
            let result = &summary["stepReceipts"]["0"]["result"];
            assert_eq!(result["error"]["code"], json!(code));
            assert_eq!(result["error"]["detail"]["kind"], json!(kind));
            assert_eq!(result["error"]["recoverable"], json!(false));
            assert_eq!(result["evidence"]["foregroundPreserved"], foreground);
            assert_eq!(result["evidence"]["cursorPreserved"], Value::Null);
            assert_eq!(result["evidence"]["windowStateChanged"], Value::Null);
            assert_eq!(result["evidence"]["wgcCleanup"]["resourceReleaseVerified"], json!(false));
            assert_eq!(result["evidence"]["wgcCleanup"]["errorsCount"], json!(1));
        }
    }

    #[test]
    fn workflow_receipts_exclude_top_level_data_for_all_twenty_steps() {
        let result = json!({
            "ok": true, "traceId": "synthetic-trace", "unknownMetadata": { "retained": true },
            "data": { "pngBase64": "p".repeat(1024), "largePayload": [1, 2, 3] },
            "evidence": { "route": "synthetic", "verified": true }
        }).as_object().unwrap().clone();
        let receipts = (0..20)
            .map(|index| (
                index.to_string(),
                workflow_step_receipt(index, "screenshot.capture", &result),
            ))
            .collect();
        let evidence = workflow_run_evidence("synthetic-workflow", receipts);
        assert_eq!(evidence["stepsRun"], json!(20));
        assert_eq!(evidence["verified"], json!(false));
        let summary = summarize_evidence(Some(&Value::Object(evidence)));
        assert_eq!(summary["stepReceipts"].as_object().unwrap().len(), 20);
        assert!(summary.get("stepReceiptsCount").is_none());
        for index in 0..20 {
            let receipt = &summary["stepReceipts"][index.to_string()];
            assert_eq!(receipt["index"], json!(index));
            assert_eq!(receipt["tool"], json!("screenshot.capture"));
            assert!(receipt["result"].get("data").is_none());
            assert_eq!(receipt["result"]["traceId"], json!("synthetic-trace"));
            assert_eq!(receipt["result"]["unknownMetadata"]["retained"], json!(true));
            assert_eq!(receipt["result"]["evidence"]["verified"], json!(true));
        }
    }

    #[cfg(windows)]
    #[test]
    fn image_region_validation_automation_step_skips_action() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let result = runtime.run_tool("automation.step", &json!({
            "resolve": {
                "kind": "image", "query": {
                    "windowHandleHash": "not-a-window", "templateBase64": "!",
                    "minimizedStrategy": "background_wake",
                    "region": {"left": 0, "top": 0, "width": 0, "height": 2},
                }
            },
            "action": {"type": "click"},
        }));
        let evidence = &result["evidence"];
        let resolve = &evidence["resolveResult"];
        println!("image-region-automation-probe={}", json!({
            "ok": result["ok"], "error": result["error"],
            "failedStep": evidence["failedStep"], "actionAttempted": evidence["actionAttempted"],
            "dispatched": evidence["dispatched"], "resolveResult": resolve,
        }));
        assert_eq!(result["ok"], json!(false));
        assert_eq!(result["error"]["code"], json!("validation_failed"));
        assert_eq!(evidence["failedStep"], json!("target.resolve"));
        assert_eq!(evidence["actionAttempted"], json!(false));
        assert_eq!(evidence["dispatched"], json!(false));
        assert!(evidence.get("actionResult").is_none());
        assert_eq!(resolve["error"]["code"], json!("validation_failed"));
        assert_eq!(resolve["evidence"]["degradedReason"], json!("image_region_invalid"));
        assert_eq!(resolve["evidence"]["inputPath"], json!("$.query.region.width"));
        for key in ["regionValidated", "captureAttempted", "templatePngDecodeAttempted", "minimizedWakeAttempted", "verified"] {
            assert_eq!(resolve["evidence"][key], json!(false), "{key}");
        }
        assert!(runtime.state.read().unwrap().targets.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn automation_step_invalid_image_strategy_skips_action() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let result = runtime.run_tool("automation.step", &json!({
            "resolve": {
                "kind": "image",
                "query": {
                    "windowHandleHash": "not-a-window", "templateBase64": "invalid",
                    "minimizedStrategy": "restore"
                }
            },
            "action": { "type": "click" }
        }));
        assert_eq!(result["ok"], json!(false));
        assert_eq!(result["error"]["code"], json!("validation_failed"));
        let evidence = &result["evidence"];
        assert_eq!(evidence["failedStep"], json!("target.resolve"));
        assert_eq!(evidence["actionAttempted"], json!(false));
        assert_eq!(evidence["dispatched"], json!(false));
        assert!(evidence.get("actionResult").is_none());
        let resolve = &evidence["resolveResult"];
        assert_eq!(resolve["ok"], json!(false));
        assert_eq!(resolve["error"]["code"], json!("validation_failed"));
        assert_eq!(resolve["evidence"]["degradedReason"], json!("minimized_strategy_invalid"));
        assert_eq!(resolve["evidence"]["captureAttempted"], json!(false));
        assert_eq!(resolve["evidence"]["captureProduced"], json!(false));
        assert_eq!(resolve["evidence"]["minimizedWakeAttempted"], json!(false));
        assert_eq!(resolve["evidence"]["verified"], json!(false));
    }
}
