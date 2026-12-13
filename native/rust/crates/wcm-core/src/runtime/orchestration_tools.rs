use serde_json::{Value, json};

use crate::admin::{create_admin_request, validate_admin_request_args};
use crate::catalog::{is_trusted_full_auto, resolve_automation_profile};
use crate::audit::{query_audit_records_checked, write_audit_record};
use crate::exec::{run_argv_command, validate_exec_run_args};
use crate::plan::{build_automation_plan_checked, build_workflow_plan_checked, plan_diff};
use crate::providers::{dom, maa, screenshot};
use crate::result::{failure, success};
use crate::types::{JsonObject, ToolDefinition};

use super::{
    AUTOMATION_STEP_REPLAY_PREFIX, CompletedIdempotencyRecord, Runtime, WORKFLOW_RUN_REPLAY_PREFIX,
};
impl Runtime {
    pub(super) fn dom_find(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        for key in args.keys() {
            if !matches!(
                key.as_str(),
                "selector" | "text" | "role" | "pageId" | "pageUrl" | "pageTitle"
            ) {
                let mut res = self.validation_failure(
                    tool,
                    started_at,
                    &format!("Unsupported dom.find field '{key}'."),
                );
                if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                    ev.insert("inputPath".to_string(), json!(format!("$.{key}")));
                    ev.insert("route".to_string(), json!("dom"));
                    ev.insert("degradedReason".to_string(), json!("dom_find_argument_invalid"));
                    ev.insert("domPageMatched".to_string(), json!(false));
                    ev.insert("domEvaluateAttempted".to_string(), json!(false));
                    ev.insert("domEvaluateResultReceived".to_string(), json!(false));
                    ev.insert("observationCompleted".to_string(), json!(false));
                    ev.insert("observationStatus".to_string(), json!("unavailable"));
                    ev.insert("dispatched".to_string(), json!(false));
                    ev.insert("verified".to_string(), json!(false));
                    ev.insert("visualChangeObserved".to_string(), Value::Null);
                }
                return res;
            }
        }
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
                screenshot::copy_capture_evidence(&payload, &mut data);
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("dom"));
                ev.insert("route".to_string(), json!("dom"));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                screenshot::copy_capture_evidence(&payload, &mut ev);
                for key in [
                    "domPageMatched",
                    "domEvaluateAttempted",
                    "domEvaluateResultReceived",
                    "dispatched",
                    "verified",
                    "visualChangeObserved",
                ] {
                    if let Some(value) = payload.get(key) {
                        data.insert(key.to_string(), value.clone());
                        ev.insert(key.to_string(), value.clone());
                    }
                }
                success(tool, started_at, data, ev)
            }
            Err(err) => {
                let mut ev = err.payload.clone();
                if tool.name == "target.resolve"
                    && let Some(raw_path) = ev.get("inputPath").and_then(Value::as_str)
                {
                    let mapped = if raw_path == "$" {
                        "$.query".to_string()
                    } else if let Some(rest) = raw_path.strip_prefix("$.") {
                        if rest.starts_with("query.") {
                            raw_path.to_string()
                        } else {
                            format!("$.query.{rest}")
                        }
                    } else {
                        raw_path.to_string()
                    };
                    ev.insert("inputPath".to_string(), json!(mapped));
                }
                ev.insert("provider".to_string(), json!("dom"));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                let next_action = if err.code == "validation_failed" {
                    "Provide a non-empty selector, text, or role on a loopback http:// or ws:// CDP endpoint."
                } else if ev.get("degradedReason").and_then(Value::as_str) == Some("dom_query_script_exception") {
                    "Inspect providerScriptError and fix the CSS selector or page query expression."
                } else if ev.get("degradedReason").and_then(Value::as_str) == Some("dom_page_not_found") {
                    "Verify pageId, pageUrl, or pageTitle against /json/list page targets."
                } else {
                    "Configure WINDOWS_CONTROL_MCP_DOM_CDP_URL on loopback and verify the target selector, text, or role."
                };
                failure(
                    tool,
                    started_at,
                    &err.code,
                    err.message,
                    next_action,
                    ev,
                    true,
                )
            }
        }
    }

    pub(super) fn maa_run(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        if let Err(err) = maa::validate_maa_run_args(args, &self.env) {
            let mut res = self.validation_failure(tool, started_at, &err.message);
            if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                ev.insert("inputPath".to_string(), json!(err.input_path));
                ev.insert("pipelineExecuted".to_string(), json!(false));
                ev.insert("dispatched".to_string(), json!(false));
                ev.insert("verified".to_string(), json!(false));
            }
            return res;
        }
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
                ev.insert("pipelineExecuted".to_string(), json!(false));
                ev.insert("dispatched".to_string(), json!(false));
                ev.insert("verified".to_string(), json!(false));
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
        if let Err(err) = validate_exec_run_args(args) {
            let mut res = self.validation_failure(tool, started_at, &err.message);
            if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                ev.insert("inputPath".to_string(), json!(err.input_path));
                ev.insert("processSpawnAttempted".to_string(), json!(false));
                ev.insert("dispatched".to_string(), json!(false));
                ev.insert("verified".to_string(), json!(false));
            }
            return res;
        }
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
                ev.insert("processSpawnAttempted".to_string(), json!(true));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                if let Some(id) = audit_id {
                    ev.insert("auditId".to_string(), json!(id));
                }
                success(tool, started_at, data, ev)
            }
            Err((code, msg)) => {
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("exec"));
                ev.insert("processSpawnAttempted".to_string(), json!(code != "validation_failed"));
                ev.insert("dispatched".to_string(), json!(false));
                ev.insert("verified".to_string(), json!(false));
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
        if let Err(err) = validate_admin_request_args(args) {
            let mut res = self.validation_failure(tool, started_at, &err.message);
            if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                ev.insert("inputPath".to_string(), json!(err.input_path));
                ev.insert("requestCreated".to_string(), json!(false));
                ev.insert("elevated".to_string(), json!(false));
                ev.insert("dispatched".to_string(), json!(false));
                ev.insert("verified".to_string(), json!(false));
            }
            return res;
        }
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
        let data = match query_audit_records_checked(&self.env, args) {
            Ok(records) => records,
            Err((input_path, msg)) => {
                let mut res = self.validation_failure(tool, started_at, &msg);
                if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                    ev.insert("inputPath".to_string(), json!(input_path));
                    ev.insert("auditScanAttempted".to_string(), json!(false));
                    ev.insert("dispatched".to_string(), json!(false));
                    ev.insert("verified".to_string(), json!(false));
                }
                return res;
            }
        };
        let mut ev = JsonObject::new();
        ev.insert("provider".to_string(), json!("audit"));
        ev.insert("auditScanAttempted".to_string(), json!(true));
        ev.insert("nativeRuntime".to_string(), json!("rust"));
        success(tool, started_at, data, ev)
    }

    pub(super) fn automation_step(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let plan = match build_automation_plan_checked(args) {
            Ok(p) => p,
            Err(err) => {
                let mut result = self.validation_failure(tool, started_at, &err.message);
                if let Some(ev) = result.get_mut("evidence").and_then(Value::as_object_mut) {
                    ev.insert("inputPath".to_string(), json!(err.input_path));
                    ev.insert("route".to_string(), json!("none"));
                    ev.insert("captureRoute".to_string(), json!("none"));
                    ev.insert("observationStatus".to_string(), json!("unavailable"));
                    ev.insert("visualChangeObserved".to_string(), Value::Null);
                    screenshot::mark_capture_not_attempted(ev);
                    ev.insert("minimizedWakeAttempted".to_string(), json!(false));
                    ev.insert("minimizedWakeApplied".to_string(), json!(false));
                    ev.insert("actionAttempted".to_string(), json!(false));
                    ev.insert("dispatched".to_string(), json!(false));
                    ev.insert("dispatchStage".to_string(), json!("before_dispatch"));
                    ev.insert("dispatchPrimitiveAttempts".to_string(), json!(0));
                    ev.insert("dispatchPrimitiveAcknowledgements".to_string(), json!(0));
                    ev.insert("partialDispatchPossible".to_string(), json!(false));
                    ev.insert("observationCompleted".to_string(), json!(false));
                    ev.insert("intrusiveFallbackRequired".to_string(), json!(false));
                    ev.insert("verified".to_string(), json!(false));
                }
                return result;
            }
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

        let mut action_call = plan.action_call_args.clone();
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

        let mut steps_run: usize = 2;
        let mut preview_res: Option<JsonObject> = None;
        if plan.verify_preview {
            steps_run = steps_run.saturating_add(1);
            let res = self.run_tool("target.preview", &json!({ "targetId": target_id }));
            if res.get("ok") != Some(&json!(true)) {
                let code = res
                    .get("error")
                    .and_then(|e| e.get("code"))
                    .and_then(Value::as_str)
                    .unwrap_or("internal_error");
                let mut ev = automation_step_stage_evidence_with_verify(
                    &plan.current_plan_id,
                    &resolve_res,
                    Some(&action_res),
                    Some(&res),
                    None,
                );
                ev.insert("failedStep".to_string(), json!("target.preview"));
                return failure(
                    tool,
                    started_at,
                    code,
                    "automation.step verify target.preview failed.",
                    "Inspect previewResult.error and prior stage receipts; action dispatch already completed.",
                    ev,
                    true,
                );
            }
            preview_res = Some(res);
        }

        let mut screenshot_res: Option<JsonObject> = None;
        if plan.verify_screenshot {
            steps_run = steps_run.saturating_add(1);
            let res = self.run_tool(
                "screenshot.capture",
                &json!({
                    "targetId": target_id,
                    "minimizedStrategy": plan.verify_minimized_strategy,
                }),
            );
            if res.get("ok") != Some(&json!(true)) {
                let code = res
                    .get("error")
                    .and_then(|e| e.get("code"))
                    .and_then(Value::as_str)
                    .unwrap_or("internal_error");
                let mut ev = automation_step_stage_evidence_with_verify(
                    &plan.current_plan_id,
                    &resolve_res,
                    Some(&action_res),
                    preview_res.as_ref(),
                    Some(&res),
                );
                ev.insert("failedStep".to_string(), json!("screenshot.capture"));
                return failure(
                    tool,
                    started_at,
                    code,
                    "automation.step verify screenshot.capture failed.",
                    "Inspect screenshotResult.error and prior stage receipts; action dispatch already completed.",
                    ev,
                    true,
                );
            }
            screenshot_res = Some(res);
        }

        let mut data = JsonObject::new();
        data.insert("planId".to_string(), json!(plan.current_plan_id));
        data.insert("actionType".to_string(), json!(plan.action_type));
        data.insert("targetId".to_string(), json!(target_id));
        data.insert("replayed".to_string(), json!(false));
        data.insert("stepsRun".to_string(), json!(steps_run));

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
        let ev = automation_step_stage_evidence_with_verify(
            &plan.current_plan_id,
            &resolve_res,
            Some(&action_res),
            preview_res.as_ref(),
            screenshot_res.as_ref(),
        );
        success(tool, started_at, data, ev)
    }

    pub(super) fn workflow_run(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        let dry_run = match args.get("dryRun") {
            None => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => {
                let mut res = self.validation_failure(tool, started_at, "workflow.run.dryRun must be a boolean.");
                if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                    ev.insert("inputPath".to_string(), json!("$.dryRun"));
                    ev.insert("stepsRun".to_string(), json!(0));
                    ev.insert("dispatched".to_string(), json!(false));
                    ev.insert("verified".to_string(), json!(false));
                }
                return res;
            }
        };
        for (field, path) in [
            ("expectedPlanId", "$.expectedPlanId"),
            ("idempotencyKey", "$.idempotencyKey"),
            ("recoveryPatchSourceAuditId", "$.recoveryPatchSourceAuditId"),
            ("reason", "$.reason"),
        ] {
            if let Some(val) = args.get(field)
                && !val.is_string()
            {
                let mut res = self.validation_failure(
                    tool,
                    started_at,
                    &format!("workflow.run.{field} must be a string."),
                );
                if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                    ev.insert("inputPath".to_string(), json!(path));
                    ev.insert("stepsRun".to_string(), json!(0));
                    ev.insert("dispatched".to_string(), json!(false));
                    ev.insert("verified".to_string(), json!(false));
                }
                return res;
            }
        }
        if let Some(ack_val) = args.get("acknowledgeIntrusive")
            && !ack_val.is_boolean()
        {
            let mut res = self.validation_failure(
                tool,
                started_at,
                "workflow.run.acknowledgeIntrusive must be a boolean.",
            );
            if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                ev.insert("inputPath".to_string(), json!("$.acknowledgeIntrusive"));
                ev.insert("stepsRun".to_string(), json!(0));
                ev.insert("dispatched".to_string(), json!(false));
                ev.insert("verified".to_string(), json!(false));
            }
            return res;
        }
        let plan = match build_workflow_plan_checked(args) {
            Ok(p) => p,
            Err(err) => {
                let mut res = self.validation_failure(tool, started_at, &err.message);
                if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                    ev.insert("inputPath".to_string(), json!(err.input_path));
                    ev.insert("stepsRun".to_string(), json!(0));
                    ev.insert("dispatched".to_string(), json!(false));
                    ev.insert("verified".to_string(), json!(false));
                }
                return res;
            }
        };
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
    automation_step_stage_evidence_with_verify(plan_id, resolve_result, action_result, None, None)
}

fn automation_step_stage_evidence_with_verify(
    plan_id: &str,
    resolve_result: &JsonObject,
    action_result: Option<&JsonObject>,
    preview_result: Option<&JsonObject>,
    screenshot_result: Option<&JsonObject>,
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
    if let Some(preview) = preview_result {
        evidence.insert("previewResult".to_string(), Value::Object(preview.clone()));
    }
    if let Some(screenshot) = screenshot_result {
        evidence.insert(
            "screenshotResult".to_string(),
            Value::Object(screenshot.clone()),
        );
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

    #[test]
    fn automation_step_rejects_invalid_action_and_budget_before_resolve_or_idempotency() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for (args, expected_path) in [
            (
                json!({
                    "idempotencyKey": "invalid-step-1",
                    "resolve": { "kind": "point", "bounds": { "left": 5, "top": 5, "width": 10, "height": 10 } },
                    "action": { "type": "scroll" }
                }),
                "$.action.direction",
            ),
            (
                json!({
                    "idempotencyKey": "invalid-step-2",
                    "resolve": { "kind": "point", "bounds": { "left": 5, "top": 5, "width": 10, "height": 10 } },
                    "action": { "type": "scroll", "direction": "down", "amount": 2.5 }
                }),
                "$.action.amount",
            ),
            (
                json!({
                    "idempotencyKey": "invalid-step-3",
                    "resolve": { "kind": "point", "bounds": { "left": 5, "top": 5, "width": 10, "height": 10 } },
                    "action": { "type": "click", "timeoutMs": 49 }
                }),
                "$.action.timeoutMs",
            ),
            (
                json!({
                    "idempotencyKey": "invalid-step-4",
                    "resolve": { "kind": "point", "bounds": { "left": 5, "top": 5, "width": 10, "height": 10 } },
                    "action": { "type": "preview" },
                    "budget": { "maxSteps": 0 }
                }),
                "$.budget.maxSteps",
            ),
            (
                json!({
                    "idempotencyKey": "invalid-step-5",
                    "resolve": { "kind": "point", "bounds": { "left": 5, "top": 5, "width": 10, "height": 10 } },
                    "action": { "type": "preview" },
                    "budget": { "maxScreenshots": 2 }
                }),
                "$.budget.maxScreenshots",
            ),
        ] {
            let result = runtime.run_tool("automation.step", &args);
            assert_eq!(result["ok"], json!(false), "{args}");
            assert_eq!(result["error"]["code"], json!("validation_failed"), "{args}");
            let evidence = &result["evidence"];
            assert_eq!(evidence["inputPath"], json!(expected_path), "{args}");
            assert_eq!(evidence["route"], json!("none"));
            assert_eq!(evidence["captureRoute"], json!("none"));
            assert_eq!(evidence["actionAttempted"], json!(false));
            assert_eq!(evidence["dispatched"], json!(false));
            assert_eq!(evidence["dispatchStage"], json!("before_dispatch"));
            assert_eq!(evidence["captureAttempted"], json!(false));
            assert_eq!(evidence["minimizedWakeAttempted"], json!(false));
            assert_eq!(evidence["verified"], json!(false));
            assert!(evidence.get("resolveResult").is_none());
            assert!(runtime.state.read().unwrap().targets.is_empty());
            assert!(runtime.state.read().unwrap().completed_idempotency_keys.is_empty());
        }
    }

    #[test]
    fn exec_audit_and_workflow_validate_arguments_before_side_effects() {
        let temp_dir = std::env::temp_dir().join(format!("wcm-orch-val-{}", crate::result::trace_id()));
        let mut env = crate::types::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".to_string(), "system-auto".to_string());
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY".to_string(), "1".to_string());
        env.insert(
            "WINDOWS_CONTROL_MCP_RUNTIME_DIR".to_string(),
            temp_dir.display().to_string(),
        );
        let runtime = Runtime::new(env);

        for (args, expected_path) in [
            (json!({}), "$.argv"),
            (json!({ "argv": [] }), "$.argv"),
            (json!({ "argv": ["   "] }), "$.argv[0]"),
            (json!({ "argv": ["cmd", 1] }), "$.argv[1]"),
            (json!({ "argv": ["cmd"], "cwd": 123 }), "$.cwd"),
            (json!({ "argv": ["cmd"], "timeoutMs": 99 }), "$.timeoutMs"),
            (json!({ "argv": ["cmd"], "timeoutMs": 60_001 }), "$.timeoutMs"),
            (json!({ "argv": ["cmd"], "timeoutMs": 100.5 }), "$.timeoutMs"),
        ] {
            let res = runtime.run_tool("exec.run", &args);
            assert_eq!(res["error"]["code"], json!("validation_failed"), "{args}");
            assert_eq!(res["evidence"]["inputPath"], json!(expected_path), "{args}");
            assert_eq!(res["evidence"]["processSpawnAttempted"], json!(false));
            assert_eq!(res["evidence"]["dispatched"], json!(false));
        }

        for (args, expected_path) in [
            (json!({ "limit": 0 }), "$.limit"),
            (json!({ "limit": 51 }), "$.limit"),
            (json!({ "limit": 1.5 }), "$.limit"),
            (json!({ "maxScan": 0 }), "$.maxScan"),
            (json!({ "maxScan": 1001 }), "$.maxScan"),
            (json!({ "maxScan": 10.5 }), "$.maxScan"),
            (json!({ "includeSummary": "true" }), "$.includeSummary"),
            (json!({ "outcome": "pending" }), "$.outcome"),
            (json!({ "planId": 42 }), "$.planId"),
        ] {
            let res = runtime.run_tool("audit.query", &args);
            assert_eq!(res["error"]["code"], json!("validation_failed"), "{args}");
            assert_eq!(res["evidence"]["inputPath"], json!(expected_path), "{args}");
            assert_eq!(res["evidence"]["auditScanAttempted"], json!(false));
        }
        let audit_ok = runtime.run_tool("audit.query", &json!({ "limit": 5.0, "maxScan": 25.0 }));
        assert_eq!(audit_ok["ok"], json!(true));
        assert_eq!(audit_ok["evidence"]["auditScanAttempted"], json!(true));

        for (args, expected_path) in [
            (
                json!({ "steps": [{ "tool": "health" }], "dryRun": "true" }),
                "$.dryRun",
            ),
            (
                json!({ "steps": [{ "tool": "health" }], "expectedPlanId": 123 }),
                "$.expectedPlanId",
            ),
            (
                json!({
                    "steps": [{ "tool": "health" }],
                    "recoveryPatches": [{ "stepIndex": 0.5 }]
                }),
                "$.recoveryPatches[0].stepIndex",
            ),
            (
                json!({
                    "steps": [{ "tool": "health", "unexpectedStepKey": 1 }]
                }),
                "$.steps[0].unexpectedStepKey",
            ),
            (
                json!({
                    "steps": [{ "tool": "health" }],
                    "unexpectedWorkflowKey": true
                }),
                "$.unexpectedWorkflowKey",
            ),
        ] {
            let res = runtime.run_tool("workflow.run", &args);
            assert_eq!(res["error"]["code"], json!("validation_failed"), "{args}");
            assert_eq!(res["evidence"]["stepsRun"], json!(0));
            assert_eq!(res["evidence"]["dispatched"], json!(false));
            assert_eq!(res["evidence"]["inputPath"], json!(expected_path), "{args}");
        }

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn maa_admin_workflow_and_automation_verify_validate_before_side_effects_and_preserve_stage_scoping() {
        let temp_dir = std::env::temp_dir().join(format!("wcm-orch-v87-{}", crate::result::trace_id()));
        let mut env = crate::types::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".to_string(), "system-auto".to_string());
        env.insert(
            "WINDOWS_CONTROL_MCP_RUNTIME_DIR".to_string(),
            temp_dir.display().to_string(),
        );
        let runtime = Runtime::new(env);

        for (args, expected_path) in [
            (json!({}), "$.pipeline"),
            (json!({ "pipeline": [] }), "$.pipeline"),
            (json!({ "pipeline": { "step1": "Click" } }), "$.pipeline.step1"),
            (
                json!({ "pipeline": { "step1": { "action": 123 } } }),
                "$.pipeline.step1.action",
            ),
            (
                json!({ "pipeline": { "step1": {} }, "dryRun": "false" }),
                "$.dryRun",
            ),
            (
                json!({ "pipeline": { "step1": {} }, "execute": 1 }),
                "$.execute",
            ),
            (
                json!({ "pipeline": { "step1": {} }, "dryRun": false, "execute": true }),
                "$.windowHandleHash",
            ),
            (
                json!({ "pipeline": { "step1": {} }, "expectedImpact": ["appAutomation", 1] }),
                "$.expectedImpact[1]",
            ),
        ] {
            let res = runtime.run_tool("maa.run", &args);
            assert_eq!(res["error"]["code"], json!("validation_failed"), "{args}");
            assert_eq!(res["evidence"]["inputPath"], json!(expected_path), "{args}");
            assert_eq!(res["evidence"]["pipelineExecuted"], json!(false));
            assert_eq!(res["evidence"]["dispatched"], json!(false));
            assert_eq!(res["evidence"]["verified"], json!(false));
        }

        for (args, expected_path) in [
            (json!({}), "$.action"),
            (json!({ "action": "   " }), "$.action"),
            (json!({ "action": 123 }), "$.action"),
            (json!({ "action": "restart", "reason": false }), "$.reason"),
            (
                json!({ "action": "restart", "acknowledgeIntrusive": "true" }),
                "$.acknowledgeIntrusive",
            ),
            (
                json!({ "action": "restart", "expectedImpact": "adminElevation" }),
                "$.expectedImpact",
            ),
            (
                json!({ "action": "restart", "expectedImpact": ["adminElevation", 9] }),
                "$.expectedImpact[1]",
            ),
        ] {
            let res = runtime.run_tool("admin.request", &args);
            assert_eq!(res["error"]["code"], json!("validation_failed"), "{args}");
            assert_eq!(res["evidence"]["inputPath"], json!(expected_path), "{args}");
            assert_eq!(res["evidence"]["requestCreated"], json!(false));
            assert_eq!(res["evidence"]["elevated"], json!(false));
            assert_eq!(res["evidence"]["dispatched"], json!(false));
            assert_eq!(res["evidence"]["verified"], json!(false));
        }
        assert!(!temp_dir.join("admin-requests").exists());

        for (args, expected_path) in [
            (
                json!({ "steps": [{ "tool": "health" }], "dryRun": true, "reason": 42 }),
                "$.reason",
            ),
            (
                json!({ "steps": [{ "tool": "health" }], "dryRun": true, "acknowledgeIntrusive": "true" }),
                "$.acknowledgeIntrusive",
            ),
        ] {
            let res = runtime.run_tool("workflow.run", &args);
            assert_eq!(res["error"]["code"], json!("validation_failed"), "{args}");
            assert_eq!(res["evidence"]["inputPath"], json!(expected_path), "{args}");
            assert_eq!(res["evidence"]["stepsRun"], json!(0));
        }

        // automation.step rejects unimplemented verify.expected before resolving.
        let bad_verify = runtime.run_tool(
            "automation.step",
            &json!({
                "resolve": {
                    "kind": "point",
                    "bounds": { "left": 5, "top": 5, "width": 10, "height": 10 }
                },
                "verify": { "expected": { "title": "Ready" } }
            }),
        );
        assert_eq!(bad_verify["error"]["code"], json!("validation_failed"));
        assert_eq!(bad_verify["evidence"]["inputPath"], json!("$.verify.expected"));
        assert_eq!(bad_verify["evidence"]["actionAttempted"], json!(false));
        assert_eq!(bad_verify["evidence"]["dispatched"], json!(false));

        // automation.step runs verify.screenshot and preserves prior stage receipts on verify failure.
        let verify_cap_fail = runtime.run_tool(
            "automation.step",
            &json!({
                "resolve": {
                    "kind": "point",
                    "bounds": { "left": 5, "top": 5, "width": 10, "height": 10 },
                    "query": { "windowHandleHash": "0000000000000000" }
                },
                "action": { "type": "preview" },
                "verify": { "screenshot": true, "minimizedStrategy": "report_only" }
            }),
        );
        assert_eq!(verify_cap_fail["ok"], json!(false));
        assert_eq!(verify_cap_fail["error"]["code"], json!("target_not_found"));
        let ev = &verify_cap_fail["evidence"];
        assert_eq!(ev["failedStep"], json!("screenshot.capture"));
        assert_eq!(ev["resolveResult"]["ok"], json!(true));
        assert_eq!(ev["actionResult"]["ok"], json!(true));
        assert_eq!(ev["screenshotResult"]["ok"], json!(false));
        assert_eq!(ev["screenshotResult"]["evidence"]["captureAttempted"], json!(false));
        for field in [
            "foregroundPreserved",
            "cursorPreserved",
            "backgroundSafe",
            "verified",
            "pngBase64",
        ] {
            assert!(ev.get(field).is_none(), "{field} must remain stage-scoped");
        }

        let preview_stage = json!({
            "ok": true,
            "data": { "previewOnly": true },
            "evidence": { "previewOnly": true, "verified": false }
        })
        .as_object()
        .unwrap()
        .clone();
        let screenshot_stage = json!({
            "ok": true,
            "data": { "pngBase64": "a".repeat(200) },
            "evidence": { "captureRoute": "wgc", "verified": false, "foregroundPreserved": true }
        })
        .as_object()
        .unwrap()
        .clone();
        let combined = automation_step_stage_evidence_with_verify(
            "plan_verify",
            ev["resolveResult"].as_object().unwrap(),
            ev["actionResult"].as_object(),
            Some(&preview_stage),
            Some(&screenshot_stage),
        );
        for field in [
            "foregroundPreserved",
            "cursorPreserved",
            "backgroundSafe",
            "verified",
            "pngBase64",
        ] {
            assert!(combined.get(field).is_none(), "{field} must remain stage-scoped");
        }
        let summary = summarize_evidence(Some(&Value::Object(combined)));
        assert_eq!(summary["previewResult"]["ok"], json!(true));
        assert_eq!(summary["screenshotResult"]["data"]["pngBase64Length"], json!(200));

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
