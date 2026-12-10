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
            let mut ev = JsonObject::new();
            ev.insert("failedStep".to_string(), json!("target.resolve"));
            ev.insert("planId".to_string(), json!(plan.current_plan_id));
            ev.insert("nativeRuntime".to_string(), json!("rust"));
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
                "Refine resolve criteria and retry.",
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
            let mut ev = JsonObject::new();
            ev.insert("failedStep".to_string(), json!(plan.action_tool_name));
            ev.insert("planId".to_string(), json!(plan.current_plan_id));
            ev.insert("nativeRuntime".to_string(), json!("rust"));
            return failure(
                tool,
                started_at,
                code,
                format!("automation.step {} failed.", plan.action_tool_name),
                "Inspect step result and retry.",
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
        let mut ev = JsonObject::new();
        ev.insert("planId".to_string(), json!(plan.current_plan_id));
        ev.insert("nativeRuntime".to_string(), json!("rust"));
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
        for (idx, step) in plan.steps.iter().enumerate() {
            let step_res = self.run_tool(&step.tool, &Value::Object(step.arguments.clone()));
            let ok = step_res.get("ok") == Some(&json!(true));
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
                let mut ev = JsonObject::new();
                ev.insert("planId".to_string(), json!(plan.current_plan_id));
                ev.insert("failedStepIndex".to_string(), json!(idx));
                ev.insert("failedStep".to_string(), json!(step.tool));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                return failure(
                    tool,
                    started_at,
                    code,
                    format!("workflow.run failed at step {idx} ({}).", step.tool),
                    "Inspect failed step or supply recoveryPatches and retry.",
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
        let mut ev = JsonObject::new();
        ev.insert("planId".to_string(), json!(plan.current_plan_id));
        ev.insert("auditId".to_string(), json!(audit_id));
        ev.insert("nativeRuntime".to_string(), json!("rust"));
        success(tool, started_at, data, ev)
    }
}
