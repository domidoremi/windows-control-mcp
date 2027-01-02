use std::sync::{Arc, Weak};

use serde_json::{Value, json};

use crate::admin::{create_admin_request, validate_admin_request_args};
use crate::catalog::{TOOL_CATALOG, is_tool_enabled, is_trusted_full_auto, resolve_automation_profile};
use crate::audit::{AuditQueryError, query_audit_records_checked, write_audit_record};
use crate::exec::{ProcessError, run_validated_command, validate_exec_run_args};
use crate::plan::{
    AutomationPlan, WorkflowStep, build_automation_plan_checked, build_workflow_plan_checked, plan_diff,
};
use crate::providers::{ProviderError, dom, maa, screenshot};
use crate::result::{failure, success};
use crate::schema_validation::validate_against_schema;
use crate::types::{JsonObject, RuntimeEnv, ToolDefinition};

use super::{CachedPlan, CompletedIdempotencyRecord, Runtime};

struct PlanReservation<'a> {
    runtime: &'a Runtime,
    key: String,
}

impl Drop for PlanReservation<'_> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.runtime.state.write() {
            state.in_flight_plans.remove(&self.key);
        }
    }
}

fn skipped_plan_evidence(plan_id: &str) -> JsonObject {
    let mut ev = JsonObject::new();
    ev.insert("planId".to_string(), json!(plan_id));
    ev.insert("nativeRuntime".to_string(), json!("rust"));
    ev.insert("stepsRun".to_string(), json!(0));
    ev.insert("route".to_string(), json!("none"));
    ev.insert("actionAttempted".to_string(), json!(false));
    ev.insert("captureAttempted".to_string(), json!(false));
    ev.insert("minimizedWakeAttempted".to_string(), json!(false));
    ev.insert("dispatched".to_string(), json!(false));
    ev.insert("visualChangeObserved".to_string(), Value::Null);
    ev.insert("verified".to_string(), json!(false));
    ev
}

// Only the action receipt describes input dispatch. A later observation may
// report dispatched=false even after input was sent.
fn step_effects(evidence: &JsonObject) -> (Option<bool>, bool) {
    let dispatched = match evidence.get("actionResult") {
        Some(action) => action.pointer("/evidence/dispatched").and_then(Value::as_bool),
        None => Some(false),
    };
    let wake = ["resolveResult", "actionResult", "screenshotResult"].iter().any(|stage| {
        evidence.get(*stage).and_then(|r| r.get("evidence")).is_some_and(|ev| {
            ["minimizedWakeAttempted", "minimizedWakeApplied", "windowStateChanged"]
                .iter().any(|field| ev.get(*field) == Some(&Value::Bool(true)))
        })
    });
    (dispatched, wake)
}

impl Runtime {
    fn resolved_target_snapshot(&self, result: &JsonObject) -> Option<Weak<JsonObject>> {
        let id = result.get("data")?.get("targetId")?.as_str()?;
        let resolved = result.get("evidence")?.pointer("/resolveResult/data/target")?.as_object()?;
        let state = self.state.read().ok()?;
        let current = state.targets.get(id)?;
        // The same locator can be resolved again while the action is running.
        (current.value.as_ref() == resolved).then(|| Arc::downgrade(&current.value))
    }

    fn run_idempotent_plan(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        key: &str,
        plan_id: &str,
        replay_only: bool,
        execute: impl FnOnce() -> JsonObject,
    ) -> JsonObject {
        if key.is_empty() {
            return execute();
        }
        let replay_key = format!("{}:{key}", tool.name);
        // Check the cache and reserve the key atomically. Nested tools need this lock too.
        let reservation = {
            let Ok(mut state) = self.state.write() else {
                let mut ev = skipped_plan_evidence(plan_id);
                ev.insert("degradedReason".to_string(), json!("idempotency_state_unavailable"));
                return failure(
                    tool, started_at, "internal_error", "Idempotency state is unavailable.",
                    "Inspect the prior execution before restarting the runtime.", ev, false,
                );
            };
            let active = state.in_flight_plans.get(&replay_key).map(String::as_str);
            let cached = state.cached_plans.get(&replay_key);
            if let Some(recorded) = active.or_else(|| cached.map(CachedPlan::plan_id)) {
                let mut ev = skipped_plan_evidence(plan_id);
                ev.insert("idempotencyInFlight".to_string(), json!(active.is_some()));
                if recorded != plan_id {
                    ev.insert("inputPath".to_string(), json!("$.idempotencyKey"));
                    ev.insert("recordedPlanId".to_string(), json!(recorded));
                    return failure(
                        tool, started_at, "validation_failed",
                        format!("idempotencyKey is bound to a different {} plan.", tool.name),
                        "Inspect the existing plan before using another key for a different operation.",
                        ev, true,
                    );
                }
                if active.is_some() {
                    ev.insert("degradedReason".to_string(), json!("idempotency_in_progress"));
                    return failure(
                        tool, started_at, "observation_cancelled",
                        "Another request is executing this plan with the same idempotencyKey.",
                        "Wait for the original result and inspect its dispatch evidence before retrying.",
                        ev, true,
                    );
                }
                if let Some(CachedPlan::FailedStep { prior_failure, .. }) = cached {
                    ev.insert("degradedReason".into(), json!("prior_step_possible_side_effect"));
                    if let Some(id) = prior_failure.get("auditId") {
                        ev.insert("sourceAuditId".into(), id.clone());
                    }
                    ev.insert("priorFailure".into(), Value::Object(prior_failure.clone()));
                    return failure(
                        tool, started_at, "observation_cancelled",
                        "The previous automation step may have changed the target. No stages were repeated.",
                        "Inspect evidence.priorFailure and the current target. Do not repeat the step.",
                        ev, false,
                    );
                }
                if let Some(CachedPlan::FailedAfterExec { prior_failure, .. }) = cached {
                    ev.insert("degradedReason".into(), json!("prior_exec_dispatched"));
                    if let Some(id) = prior_failure.get("auditId") {
                        ev.insert("sourceAuditId".into(), id.clone());
                    }
                    ev.insert("priorFailure".into(), Value::Object(prior_failure.clone()));
                    return failure(
                        tool, started_at, "observation_cancelled",
                        "The previous workflow started a process before failing. No steps were repeated.",
                        "Inspect evidence.priorFailure and the process effects. Do not automatically resubmit the workflow.",
                        ev, false,
                    );
                }
                if let Some(CachedPlan::FailedWorkflow { prior_failure, .. }) = cached {
                    let side_effect_observed = prior_failure
                        .get("sideEffectObserved")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    ev.insert(
                        "degradedReason".into(),
                        json!(if side_effect_observed {
                            "prior_workflow_side_effect"
                        } else {
                            "prior_non_recoverable_failure"
                        }),
                    );
                    if let Some(id) = prior_failure.get("auditId") {
                        ev.insert("sourceAuditId".into(), id.clone());
                    }
                    ev.insert("priorFailure".into(), Value::Object(prior_failure.clone()));
                    return failure(
                        tool, started_at, "observation_cancelled",
                        if side_effect_observed {
                            "The previous workflow recorded a side effect before failing. No steps were repeated."
                        } else {
                            "The previous workflow failed with a non-recoverable result. No steps were repeated."
                        },
                        "Inspect evidence.priorFailure before using a new key or starting a recovery workflow.",
                        ev, false,
                    );
                }
                if let Some(CachedPlan::Completed { record, target }) = cached {
                    let mut data = record.data.clone();
                    data.insert("replayed".to_string(), json!(true));
                    ev.insert("replayed".to_string(), json!(true));
                    if tool.name == "workflow.run" || !record.source_audit_id.is_empty() {
                        ev.insert("sourceAuditId".into(), json!(record.source_audit_id));
                    }
                    if tool.name == "automation.step" {
                        let current = data.get("targetId").and_then(Value::as_str)
                            .and_then(|id| state.targets.get(id));
                        let status = match (current, target) {
                            (None, _) => "missing",
                            (Some(_), None) => "unknown",
                            (Some(now), Some(prior)) if prior.ptr_eq(&Arc::downgrade(&now.value)) => "cached",
                            _ => "replaced",
                        };
                        data.insert("targetCacheStatus".into(), json!(status));
                        let mut replay = success(tool, started_at, data, ev);
                        if status != "cached" {
                            replay.insert("warnings".into(), json!([
                                "Treat targetId as historical. Use target.resolve for a fresh target; do not repeat the step."
                            ]));
                        }
                        return replay;
                    }
                    return success(tool, started_at, data, ev);
                }
            }
            if replay_only {
                let mut ev = skipped_plan_evidence(plan_id);
                ev.insert("degradedReason".into(), json!("idempotency_receipt_unavailable"));
                return failure(
                    tool, started_at, "observation_cancelled",
                    "No cached receipt is available. No stages were executed.",
                    "A missing receipt does not rule out prior execution. Inspect the target or audit records before continuing.",
                    ev, false,
                );
            }
            state.in_flight_plans.insert(replay_key.clone(), plan_id.to_string());
            PlanReservation { runtime: self, key: replay_key }
        };

        let mut result = execute();
        if tool.name == "automation.step" && result.get("ok") == Some(&Value::Bool(false))
            && let Some(evidence) = result.get_mut("evidence").and_then(Value::as_object_mut)
        {
            let (dispatched, wake) = step_effects(evidence);
            if dispatched != Some(false) || wake {
                let mut prior_failure = JsonObject::new();
                prior_failure.insert("actionDispatched".into(), json!(dispatched));
                prior_failure.insert("windowEffectPossible".into(), json!(wake));
                for field in ["failedStep", "auditId", "auditRecorded"] {
                    if let Some(value) = evidence.get(field) {
                        prior_failure.insert(field.into(), value.clone());
                    }
                }
                self.remember_plan(reservation.key.clone(), CachedPlan::FailedStep {
                    plan_id: plan_id.to_string(), prior_failure,
                });
                evidence.insert("idempotencyKeyConsumed".into(), json!(true));
                if let Some(error) = result.get_mut("error").and_then(Value::as_object_mut)
                    && error.get("recoverable") == Some(&Value::Bool(true))
                {
                    error.insert("recoverable".into(), json!(false));
                    error.insert("nextAction".into(), json!("Do not repeat the step. Inspect the target and stage receipts first."));
                }
            }
        }
        if result.get("ok") == Some(&Value::Bool(true))
            && let Some(data) = result.get("data").and_then(Value::as_object)
        {
            let record = CompletedIdempotencyRecord {
                plan_id: plan_id.to_string(),
                data: workflow_replay_data(tool.name, data),
                source_audit_id: data.get("auditId").and_then(Value::as_str).unwrap_or_default().to_string(),
            };
            let target = if tool.name == "automation.step" {
                self.resolved_target_snapshot(&result)
            } else {
                None
            };
            self.remember_plan(reservation.key.clone(), CachedPlan::Completed { record, target });
        }
        result
    }

    pub(super) fn dom_list(
        &self, tool: &ToolDefinition, started_at: i64, args: &JsonObject,
        list: impl FnOnce(&RuntimeEnv, &JsonObject) -> Result<JsonObject, ProviderError>,
    ) -> JsonObject {
        let raw_args = Value::Object(args.clone());
        if let Some(issue) = validate_against_schema(&raw_args, &tool.input_schema, "$") {
            let mut evidence = JsonObject::new();
            super::populate_pre_dispatch_validation_evidence(tool, &raw_args, &issue.path, &mut evidence);
            evidence.insert("inputPath".into(), json!(issue.path));
            evidence.insert("validationReason".into(), json!(issue.reason));
            evidence.insert("expected".into(), issue.expected);
            return failure(tool, started_at, "validation_failed",
                format!("Invalid dom.list argument at {}.", issue.path),
                "Supply a DOM locator and check the indicated field.", evidence, false);
        }
        let mut payload = match list(&self.env, args) {
            Ok(payload) => payload,
            Err(mut err) => {
                err.payload.remove("candidates");
                err.payload.insert("targetStored".into(), json!(false));
                err.payload.insert("dispatched".into(), json!(false));
                err.payload.insert("verified".into(), json!(false));
                return self.windows_provider_failure(tool, started_at, &err,
                    "Check the configured CDP page and locator before listing again.");
            }
        };
        let mut data = JsonObject::new();
        // Candidate locators belong only in direct data, not evidence or receipts.
        if let Some(candidates) = payload.remove("candidates") {
            data.insert("candidates".into(), candidates);
        }
        for key in ["count", "offset", "limitedTo", "nextOffset", "searchComplete", "truncated", "truncationReason"] {
            if let Some(value) = payload.get(key) {
                data.insert(key.into(), value.clone());
            }
        }
        payload.insert("targetStored".into(), json!(false));
        payload.insert("dispatched".into(), json!(false));
        payload.insert("verified".into(), json!(false));
        success(tool, started_at, data, payload)
    }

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
        self.resolve_dom_target(tool, started_at, args, None)
    }

    pub(super) fn resolve_dom_target(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        query: &JsonObject,
        guard: Option<&crate::plan::ValidatedBounds>,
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
                self.finish_dynamic_resolution(tool, started_at, guard, data, ev)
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
                    "Check the selected page and all filters. A direct WebSocket only matches its attached page."
                } else if ev.get("degradedReason").and_then(Value::as_str) == Some("dom_page_info_unavailable") {
                    "Use a page WebSocket supporting Target.getTargetInfo or a loopback HTTP endpoint with /json/list."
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
                // Workflows retain evidence but omit the step's data.
                for key in [
                    "mode", "dryRun", "execute", "simulated", "pipelineExecuted", "dispatched", "verified",
                ] {
                    ev.insert(key.into(), pipeline[key].clone());
                }
                ev.insert("provider".to_string(), json!("maa"));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                if let Some(id) = audit_id {
                    ev.insert("auditId".to_string(), json!(id));
                }
                success(tool, started_at, pipeline, ev)
            }
            Err(err) => {
                let mut ev = err.payload;
                ev.insert("provider".to_string(), json!("maa"));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                let unavailable = err.code == "provider_unavailable";
                let next_action = if unavailable {
                    "Use dryRun=true to scan only. Do not retry native pipeline execution in this runtime."
                } else {
                    "Use a safe Maa pipeline and provide a valid windowHandleHash when executing."
                };
                failure(
                    tool,
                    started_at,
                    &err.code,
                    err.message,
                    next_action,
                    ev,
                    !unavailable,
                )
            }
        }
    }

    pub(super) fn exec_run(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        let command = match validate_exec_run_args(args) {
            Ok(command) => command,
            Err(err) => {
                let mut res = self.validation_failure(tool, started_at, &err.message);
                if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                    ev.insert("inputPath".to_string(), json!(err.input_path));
                    super::mark_tool_not_dispatched(tool, ev);
                }
                return res;
            }
        };
        if let Some(blocked) = self.intrusive_action_preflight(tool, started_at, args) {
            return blocked;
        }
        self.exec_receipt(tool, started_at, run_validated_command(command))
    }

    fn exec_receipt(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        result: Result<JsonObject, ProcessError>,
    ) -> JsonObject {
        let mut ev = JsonObject::new();
        ev.insert("processSpawnAttempted".into(), json!(true));
        ev.insert("verified".into(), json!(false));
        let (data, error) = match result {
            Ok(data) => {
                ev.insert("exitCode".into(), data["exitCode"].clone());
                ev.insert("timedOut".into(), data["timedOut"].clone());
                for key in crate::exec::PROCESS_DIAGNOSTIC_FIELDS {
                    if let Some(value) = data.get(*key) { ev.insert((*key).into(), value.clone()); }
                }
                // A timeout wins even if the process exited during termination.
                let error = if data["timedOut"] == true {
                    Some(ProcessError {
                        code: "timeout", message: "exec.run timed out.".into(), dispatched: true,
                        diagnostics: JsonObject::new(),
                    })
                } else if data["exitCode"] != 0 {
                    Some(ProcessError {
                        code: "process_failed",
                        message: format!("exec.run did not exit successfully (exitCode={}).", data["exitCode"]),
                        dispatched: true,
                        diagnostics: JsonObject::new(),
                    })
                } else if data.get("processScope").and_then(Value::as_str) == Some("owned_tree")
                    && data.get("treeCleanupCompleted").and_then(Value::as_bool) != Some(true) {
                    Some(ProcessError {
                        code: "provider_unavailable",
                        message: "exec.run could not confirm its owned process tree exited.".into(),
                        dispatched: true, diagnostics: JsonObject::new(),
                    })
                } else {
                    None
                };
                (data, error)
            }
            Err(err) => {
                ev.extend(err.diagnostics.clone());
                (JsonObject::new(), Some(err))
            },
        };
        let dispatched = error.as_ref().is_none_or(|err| err.dispatched);
        ev.insert("dispatched".into(), json!(dispatched));

        // Keep argv, output and OS error messages out of the audit log.
        let mut record = JsonObject::new();
        record.insert("action".into(), json!(tool.name));
        record.insert("capability".into(), json!(tool.capability));
        record.insert("profile".into(), json!(resolve_automation_profile(&self.env)));
        record.insert("outcome".into(), json!(if error.is_some() { "failure" } else { "success" }));
        let mut summary = ev.clone();
        if let Some(err) = &error {
            summary.insert("errorCode".into(), json!(err.code));
        }
        record.insert("summary".into(), Value::Object(summary));
        let audit_id = write_audit_record(&self.env, record).ok().and_then(|mut r| r.remove("auditId"));
        ev.insert("provider".into(), json!(tool.provider));
        ev.insert("nativeRuntime".into(), json!("rust"));
        ev.insert("auditRecorded".into(), json!(audit_id.is_some()));
        if let Some(id) = audit_id {
            ev.insert("auditId".into(), id);
        }
        let Some(err) = error else {
            return success(tool, started_at, data, ev);
        };
        let next = if dispatched {
            "The process started. Check its effects before any retry; do not automatically repeat the command."
        } else {
            "Verify argv and cwd, then retry."
        };
        let mut result = failure(tool, started_at, err.code, err.message, next, ev, !dispatched);
        if !data.is_empty() {
            result.insert("data".into(), Value::Object(data));
        }
        result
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
                // Keep caller-supplied impact descriptions in the request, not the audit log.
                let summary = data.iter()
                    .filter(|(key, _)| key.as_str() != "expectedImpact")
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect();
                audit_rec.insert("summary".to_string(), Value::Object(summary));
                let audit_id = write_audit_record(&self.env, audit_rec)
                    .ok()
                    .and_then(|r| r.get("auditId").and_then(Value::as_str).map(ToString::to_string));
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("admin-broker"));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                // Workflow receipts omit data. Keep the pending request identifiable there.
                ev.insert("requestCreated".to_string(), json!(true));
                for field in ["requestId", "status", "elevated"] {
                    ev.insert(field.to_string(), data[field].clone());
                }
                ev.insert("auditRecorded".to_string(), json!(audit_id.is_some()));
                if let Some(id) = audit_id {
                    ev.insert("auditId".to_string(), json!(id));
                }
                success(tool, started_at, data, ev)
            }
            Err((code, msg)) => {
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("admin-broker"));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                ev.insert("requestCreated".to_string(), json!(false));
                ev.insert("elevated".to_string(), json!(false));
                ev.insert("auditRecorded".to_string(), json!(false));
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
        let mut ev = JsonObject::new();
        ev.insert("provider".to_string(), json!("audit"));
        ev.insert("auditScanAttempted".to_string(), json!(true));
        ev.insert("nativeRuntime".to_string(), json!("rust"));
        match query_audit_records_checked(&self.env, args) {
            Ok(records) => success(tool, started_at, records, ev),
            Err(AuditQueryError::Read(kind)) => {
                ev.insert("verified".to_string(), json!(false));
                failure(
                    tool,
                    started_at,
                    "provider_unavailable",
                    format!("audit.query could not read the audit log: {kind}."),
                    "Check that audit.jsonl is a readable file in WINDOWS_CONTROL_MCP_RUNTIME_DIR.",
                    ev,
                    true,
                )
            }
            Err(AuditQueryError::InvalidInput(input_path, msg)) => {
                let mut res = self.validation_failure(tool, started_at, &msg);
                if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                    ev.insert("inputPath".to_string(), json!(input_path));
                    ev.insert("auditScanAttempted".to_string(), json!(false));
                    ev.insert("dispatched".to_string(), json!(false));
                    ev.insert("verified".to_string(), json!(false));
                }
                res
            }
        }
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
                    ev.insert("stepsRun".to_string(), json!(0));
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
        if plan.exceeded_budget_field().is_some() {
            return failure(
                tool,
                started_at,
                "budget_exceeded",
                "automation.step plan exceeded maxSteps or maxScreenshots budget.",
                "Adjust budget.maxSteps or budget.maxScreenshots and retry.",
                skipped_plan_evidence(&plan.current_plan_id),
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

        if !plan.matches_expected_id(expected_plan_id) {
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
            let mut ev = skipped_plan_evidence(&plan.current_plan_id);
            ev.insert("planDiff".to_string(), Value::Object(diff));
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
            let mut ev = skipped_plan_evidence(&plan.current_plan_id);
            ev.insert("planDiff".to_string(), Value::Object(diff));
            return success(tool, started_at, data, ev);
        }

        let replay_only = args.get("replayOnly") == Some(&Value::Bool(true));
        self.run_idempotent_plan(tool, started_at, idempotency_key, &plan.current_plan_id, replay_only, || {
            let mut result = self.execute_automation_plan(tool, started_at, args, &plan);
            if args.get("recordAudit") == Some(&Value::Bool(true)) {
                self.record_step_audit(tool, &plan.current_plan_id, idempotency_key, &mut result);
            }
            result
        })
    }

    fn record_step_audit(&self, tool: &ToolDefinition, plan_id: &str, key: &str, result: &mut JsonObject) {
        let succeeded = result["ok"] == true;
        let Some(ev) = result.get_mut("evidence").and_then(Value::as_object_mut) else { return };
        let (dispatched, wake) = step_effects(ev);
        // Allowlist only recovery metadata; stage results contain target and user data.
        let mut summary = JsonObject::new();
        summary.insert("actionDispatched".into(), json!(dispatched));
        summary.insert("windowEffectPossible".into(), json!(wake));
        for field in ["stepsRun", "actionAttempted", "failedStep", "conditionVerified"] {
            if let Some(value) = ev.get(field) {
                summary.insert(field.into(), value.clone());
            }
        }
        let mut record = JsonObject::new();
        record.insert("action".into(), json!(tool.name));
        record.insert("capability".into(), json!(tool.capability));
        record.insert("profile".into(), json!(resolve_automation_profile(&self.env)));
        record.insert("outcome".into(), json!(if succeeded { "success" } else { "failure" }));
        record.insert("planId".into(), json!(plan_id));
        if !key.is_empty() {
            record.insert("idempotencyKey".into(), json!(key));
        }
        record.insert("summary".into(), Value::Object(summary));
        let id = write_audit_record(&self.env, record).ok().and_then(|mut r| r.remove("auditId"));
        ev.insert("auditRecorded".into(), json!(id.is_some()));
        if let Some(id) = id {
            ev.insert("auditId".into(), id.clone());
            if let Some(data) = result.get_mut("data").and_then(Value::as_object_mut) {
                data.insert("auditId".into(), id);
            }
        }
    }

    fn execute_automation_plan(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
        plan: &AutomationPlan,
    ) -> JsonObject {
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
            let resolve_error = resolve_res.get("error");
            let recoverable = resolve_error.and_then(|e| e.get("recoverable"))
                == Some(&Value::Bool(true));
            let code = resolve_error.and_then(|e| e.get("code"))
                .and_then(Value::as_str)
                .unwrap_or("target_not_found");
            return failure(
                tool,
                started_at,
                code,
                "automation.step target.resolve failed.",
                "Inspect resolveResult.error.nextAction and resolveResult.evidence before continuing; the action was not executed.",
                ev,
                recoverable,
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
        // An observation's own dispatched=false says nothing about the preceding action.
        let action_not_dispatched = action_res.get("evidence").and_then(|e| e.get("dispatched"))
            == Some(&Value::Bool(false));
        if action_res.get("ok") != Some(&json!(true)) {
            let action_error = action_res.get("error");
            let recoverable = action_not_dispatched
                && action_error.and_then(|e| e.get("recoverable")) == Some(&Value::Bool(true));
            let code = action_error.and_then(|e| e.get("code"))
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
                if recoverable {
                    "Inspect actionResult.error and both stage receipts before retrying."
                } else {
                    "Do not repeat this step. Inspect the target and actionResult.error.nextAction before continuing."
                },
                ev,
                recoverable,
            );
        }

        let observation_guidance = if action_not_dispatched {
            "Inspect the failed observation's error.nextAction and actionResult.evidence.dispatched before continuing."
        } else {
            "Do not repeat this step. Inspect actionResult.evidence.dispatched and the target state, then follow the failed observation's error.nextAction."
        };
        let mut preview_res: Option<JsonObject> = None;
        if plan.verify_preview {
            let res = self.run_tool("target.preview", &json!({ "targetId": target_id }));
            if res.get("ok") != Some(&json!(true)) {
                let error = res.get("error");
                let recoverable = action_not_dispatched
                    && error.and_then(|e| e.get("recoverable")) == Some(&Value::Bool(true));
                let code = error.and_then(|e| e.get("code"))
                    .and_then(Value::as_str)
                    .unwrap_or("internal_error");
                let mut ev = automation_step_stage_evidence_with_verify(
                    &plan.current_plan_id,
                    &resolve_res,
                    Some(&action_res),
                    Some(&res),
                    None,
                    None,
                );
                ev.insert("failedStep".to_string(), json!("target.preview"));
                return failure(
                    tool,
                    started_at,
                    code,
                    "automation.step verify target.preview failed.",
                    observation_guidance,
                    ev,
                    recoverable,
                );
            }
            preview_res = Some(res);
        }

        // Wait before capturing: a rejected condition must not create a verification file.
        let mut condition_res = None;
        if let Some(expected) = &plan.expected_window {
            let res = self.run_tool("observe.waitFor", expected);
            if res.get("ok") != Some(&Value::Bool(true)) {
                let error = res.get("error");
                let recoverable = action_not_dispatched
                    && error.and_then(|e| e.get("recoverable")) == Some(&Value::Bool(true));
                let code = error.and_then(|e| e.get("code")).and_then(Value::as_str)
                    .unwrap_or("internal_error");
                let mut ev = automation_step_stage_evidence_with_verify(
                    &plan.current_plan_id, &resolve_res, Some(&action_res),
                    preview_res.as_ref(), Some(&res), None,
                );
                ev.insert("failedStep".into(), json!("observe.waitFor"));
                return failure(
                    tool, started_at, code, "automation.step expected condition was not confirmed.",
                    "Do not repeat the action. Inspect conditionResult and retry only observe.waitFor if needed.",
                    ev, recoverable,
                );
            }
            condition_res = Some(res);
        }

        let mut screenshot_res: Option<JsonObject> = None;
        if plan.verify_screenshot {
            let mut capture = json!({
                "targetId": target_id,
                "minimizedStrategy": plan.verify_minimized_strategy,
            });
            if let Some(region) = &plan.verify_region {
                capture["region"] = region.clone();
            }
            let res = self.run_tool("screenshot.capture", &capture);
            if res.get("ok") != Some(&json!(true)) {
                let error = res.get("error");
                let recoverable = action_not_dispatched
                    && error.and_then(|e| e.get("recoverable")) == Some(&Value::Bool(true));
                let code = error.and_then(|e| e.get("code"))
                    .and_then(Value::as_str)
                    .unwrap_or("internal_error");
                let mut ev = automation_step_stage_evidence_with_verify(
                    &plan.current_plan_id,
                    &resolve_res,
                    Some(&action_res),
                    preview_res.as_ref(),
                    condition_res.as_ref(),
                    Some(&res),
                );
                ev.insert("failedStep".to_string(), json!("screenshot.capture"));
                return failure(
                    tool,
                    started_at,
                    code,
                    "automation.step verify screenshot.capture failed.",
                    observation_guidance,
                    ev,
                    recoverable,
                );
            }
            screenshot_res = Some(res);
        }

        let mut data = JsonObject::new();
        data.insert("planId".to_string(), json!(plan.current_plan_id));
        data.insert("actionType".to_string(), json!(plan.action_type));
        data.insert("targetId".to_string(), json!(target_id));
        data.insert("replayed".to_string(), json!(false));
        if let Some(file) = screenshot_res.as_ref().and_then(screenshot_file_receipt) {
            data.insert("savedScreenshot".into(), file);
        }
        let ev = automation_step_stage_evidence_with_verify(
            &plan.current_plan_id,
            &resolve_res,
            Some(&action_res),
            preview_res.as_ref(),
            condition_res.as_ref(),
            screenshot_res.as_ref(),
        );
        if let Some(expected) = &plan.expected_window {
            data.insert("condition".into(), expected["condition"].clone());
            data.insert("conditionVerified".into(), ev["conditionVerified"].clone());
        }
        data.insert("stepsRun".to_string(), ev["stepsRun"].clone());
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
            let mut ev = skipped_plan_evidence(&plan.current_plan_id);
            ev.insert("planDiff".to_string(), Value::Object(diff));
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

        // The workflow allowlist is broader than the tools enabled in this runtime.
        // Check the entire plan before any step can have side effects. Dispatch still
        // performs the normal tool-specific checks.
        for (index, step) in plan.steps.iter().enumerate() {
            let definition = TOOL_CATALOG.iter().find(|candidate| candidate.name == step.tool);
            let step_evidence = |path: &str| {
                let mut ev = skipped_plan_evidence(&plan.current_plan_id);
                ev.insert("inputPath".into(), json!(path));
                ev.insert("failedStepIndex".into(), json!(index));
                ev.insert("failedStep".into(), json!(step.tool));
                if step.tool == "audit.query" {
                    ev.insert("auditScanAttempted".into(), json!(false));
                }
                ev
            };
            if let Some(enabled) = definition.filter(|candidate| is_tool_enabled(candidate, &self.env)) {
                // Validate the effective arguments, after recovery patches and response controls.
                let path = format!("$.steps[{index}].arguments");
                let mut arguments = Value::Object(step.arguments.clone());
                if step.session_from_step.is_some() {
                    // Only for schema validation. Execution binds the ID from this run's start receipt.
                    arguments["sessionId"] = json!("obs_pending");
                }
                if step.window_from_step.is_some() {
                    // Validate the scoped tool without enumerating windows during preview.
                    arguments["windowHandleHash"] = json!("window_pending");
                }
                if step.target_from_step.is_some() {
                    // Validate shape only; execution uses this run's resolve receipt.
                    let field = if step.tool == "target.list" { "rootTargetId" } else { "targetId" };
                    arguments[field] = json!("target_pending");
                }
                if let Some(issue) = validate_against_schema(
                    &arguments, &enabled.input_schema, &path,
                ) {
                    let mut ev = step_evidence(&issue.path);
                    let message = match super::observation_schema_message(&step.tool, &issue, &path) {
                        Some(reason) => format!("Workflow step {index}: {reason} No steps ran."),
                        None => format!("Workflow step {index} ({}) does not match its input schema. No steps ran.", step.tool),
                    };
                    ev.insert("validationReason".into(), json!(issue.reason));
                    ev.insert("expected".into(), issue.expected);
                    ev.insert("actual".into(), json!(issue.actual));
                    return failure(
                        tool, started_at, "validation_failed",
                        message,
                        "Check inputPath against the step arguments after recoveryPatches, then preview the corrected workflow.",
                        ev, false,
                    );
                }
                if step.tool == "observe.waitFor"
                    && step.arguments.get("condition").and_then(Value::as_str).is_some_and(super::core_tools::dom_wait_condition)
                    && !self.dom_wait_enabled()
                {
                    let mut ev = step_evidence(&path);
                    ev.insert("enableEnv".into(), json!("WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER"));
                    return failure(tool, started_at, "capability_disabled",
                        "Workflow DOM waiting requires the DOM provider. No steps ran.",
                        "Enable the DOM provider for this trusted runtime and configure a loopback CDP endpoint.", ev, false);
                }
                // A bound session's hints are known after patching. Do not inspect live
                // sessions during preflight when the caller supplies a literal sessionId.
                let source = step.session_from_step.map(|source| &plan.steps[source]);
                let uia_query = match step.tool.as_str() {
                    "target.resolve" => arguments["kind"] == "uia",
                    "observe.waitFor" => arguments["condition"].as_str().is_some_and(super::core_tools::native_wait_condition),
                    _ => false,
                };
                let validation = if step.tool == "observe.waitFor"
                    && let Err(error) = crate::plan::validate_value_wait(&step.arguments)
                {
                    Err((error.input_path.trim_start_matches("$.").into(), error.message))
                } else if step.tool == "observe.waitFor"
                    && let Err(error) = crate::plan::validate_range_wait(&step.arguments)
                {
                    Err((error.input_path.trim_start_matches("$.").into(), error.message))
                } else if step.tool == "window.setBounds"
                    && let Err(error) = crate::plan::parse_window_bounds(arguments.as_object().unwrap())
                {
                    Err((error.input_path.trim_start_matches("$.").into(), error.message))
                } else if uia_query
                    && let Some(value) = arguments["query"].get("index")
                    && let Err(message) = crate::providers::uia::parse_index(value)
                {
                    Err(("query.index".into(), message.into()))
                } else if step.tool == "target.read"
                    && step.target_from_step.is_none()
                    && step.arguments.contains_key("textOffset")
                    && step.arguments.get("targetId").and_then(Value::as_str)
                        .and_then(|id| self.get_target(id.trim()))
                        .is_some_and(|target| target.get("kind").and_then(Value::as_str) == Some("dom"))
                {
                    Err(("textOffset".into(), "DOM target.read does not accept textOffset.".into()))
                } else if step.tool == "target.resolve" {
                    check_workflow_resolution(&step.arguments, source)
                } else if step.tool == "screenshot.capture" {
                    // The schema already checked types. Leave target lookup to execution.
                    let selectors = ["windowHandleHash", "targetId"];
                    if let Some(field) = selectors.into_iter().find(|key| {
                        arguments[*key].as_str().is_some_and(|value| value.trim().is_empty())
                    }) {
                        Err((field.into(), format!("{field} must not be blank.")))
                    } else if !selectors.iter().any(|key| arguments.get(*key).is_some()) {
                        Err(("windowHandleHash".into(), "Specify windowHandleHash, targetId or windowFromStep for the capture.".into()))
                    } else {
                        Ok(())
                    }
                } else if let Some(source) = source {
                    check_bound_observation(step, source)
                } else if step.tool == "observe.waitFor"
                    && matches!(step.arguments["condition"].as_str(), Some("window_present" | "window_absent"))
                {
                    if step.arguments.contains_key("sessionId") {
                        Err(("sessionId".into(), "Window waits do not accept a UIA session.".into()))
                    } else {
                        crate::plan::resolve_window_hash("window", &step.arguments)
                            .map(|_| ()).map_err(|e| (e.field.into(), e.message.into()))
                    }
                } else {
                    Ok(())
                };
                if let Err((field, message)) = validation {
                    let input_path = if field == "sessionFromStep" {
                        format!("$.steps[{index}].sessionFromStep")
                    } else {
                        format!("{path}.{field}")
                    };
                    return failure(
                        tool, started_at, "validation_failed",
                        format!("Workflow step {index}: {message} No steps ran."),
                        "Correct the step at inputPath after recoveryPatches, then preview again.",
                        step_evidence(&input_path), false,
                    );
                }
                if step.tool == "audit.query"
                    && let Err(AuditQueryError::InvalidInput(field, message)) = crate::audit::parse_audit_window(&step.arguments)
                {
                    let ev = step_evidence(&format!("{path}{}", field.trim_start_matches('$')));
                    return failure(
                        tool, started_at, "validation_failed",
                        format!("Workflow step {index}: {message} No steps ran."),
                        "Correct the audit filters or cursor at inputPath and preview the workflow again.",
                        ev, false,
                    );
                }
                if step.tool == "automation.step"
                    && let Err((code, field, message)) = check_nested_automation(&step.arguments)
                {
                    let ev = step_evidence(&format!("{path}{}", field.trim_start_matches('$')));
                    return failure(
                        tool, started_at, code,
                        format!("Workflow step {index} (automation.step): {message} No steps ran."),
                        "Correct the nested automation plan at inputPath and preview the workflow again.",
                        ev, false,
                    );
                }
                if let Err((field, message)) = check_workflow_visual(step) {
                    return failure(
                        tool, started_at, "validation_failed",
                        format!("Workflow step {index}: {message} No steps ran."),
                        "Correct the visual query at inputPath and preview the workflow again.",
                        step_evidence(&format!("{path}.{field}")), false,
                    );
                }
                continue;
            }
            let mut ev = step_evidence(&format!("$.steps[{index}].tool"));
            if let Some(key) = definition.and_then(|candidate| candidate.enable_env) {
                ev.insert("enableEnv".to_string(), json!(key));
            }
            return failure(
                tool, started_at, "capability_disabled",
                format!("Workflow step {index} ({}) is not enabled. No steps ran.", step.tool),
                "Use capabilities.list to check available tools, then revise and preview the workflow.",
                ev, true,
            );
        }

        if dry_run {
            let mut data = JsonObject::new();
            data.insert("dryRun".to_string(), json!(true));
            data.insert("planId".to_string(), json!(plan.current_plan_id));
            data.insert("plannedTools".to_string(), json!(plan.planned_tools));
            let bindings: JsonObject = plan.steps.iter().enumerate().filter_map(|(index, step)| {
                step.session_from_step.map(|source| (index.to_string(), json!(source)))
            }).collect();
            if !bindings.is_empty() {
                data.insert("sessionBindings".into(), Value::Object(bindings));
            }
            let stops: JsonObject = plan.steps.iter().enumerate()
                .filter(|(_, step)| step.always_run)
                .map(|(index, step)| (index.to_string(), json!(step.session_from_step)))
                .collect();
            if !stops.is_empty() {
                data.insert("alwaysRunStops".into(), Value::Object(stops));
            }
            let windows: JsonObject = plan.steps.iter().enumerate().filter_map(|(index, step)| {
                step.window_from_step.map(|source| (index.to_string(), json!(source)))
            }).collect();
            if !windows.is_empty() {
                data.insert("windowBindings".into(), Value::Object(windows));
            }
            let targets: JsonObject = plan.steps.iter().enumerate().filter_map(|(index, step)| {
                step.target_from_step.map(|source| (index.to_string(), json!(source)))
            }).collect();
            if !targets.is_empty() {
                data.insert("targetBindings".into(), Value::Object(targets));
            }
            data.insert(
                "appliedRecoveryPatchCount".to_string(),
                json!(plan.applied_patch_count),
            );
            return success(tool, started_at, data, skipped_plan_evidence(&plan.current_plan_id));
        }

        let plan_id = &plan.current_plan_id;
        let replay_only = args.get("replayOnly") == Some(&Value::Bool(true));
        self.run_idempotent_plan(tool, started_at, idempotency_key, plan_id, replay_only, || {
            self.execute_workflow_plan(tool, started_at, plan_id, plan.steps, idempotency_key, patch_source_audit_id)
        })
    }

    fn execute_workflow_plan(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        plan_id: &str,
        steps: Vec<WorkflowStep>,
        idempotency_key: &str,
        patch_source_audit_id: &str,
    ) -> JsonObject {
        self.execute_workflow_plan_with(tool, started_at, plan_id, steps,
            idempotency_key, patch_source_audit_id, |name, args| self.run_tool(name, args))
    }

    fn execute_workflow_plan_with(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        plan_id: &str,
        steps: Vec<WorkflowStep>,
        idempotency_key: &str,
        patch_source_audit_id: &str,
        mut run: impl FnMut(&str, &Value) -> JsonObject,
    ) -> JsonObject {
        let record_audit = |failed: Option<(usize, &str, bool)>, resource_ids: &JsonObject| {
            let mut record = JsonObject::new();
            record.insert("action".into(), json!(tool.name));
            record.insert("capability".into(), json!(tool.capability));
            record.insert("profile".into(), json!(resolve_automation_profile(&self.env)));
            record.insert("outcome".into(), json!(if failed.is_some() { "failure" } else { "success" }));
            record.insert("planId".into(), json!(plan_id));
            if !idempotency_key.is_empty() {
                record.insert("idempotencyKey".into(), json!(idempotency_key));
            }
            if !patch_source_audit_id.is_empty() {
                record.insert("recoveryPatchSourceAuditId".into(), json!(patch_source_audit_id));
            }
            // Persist recovery metadata, never step arguments, output or provider messages.
            let mut summary = resource_ids.clone();
            if let Some((index, name, effect)) = failed {
                summary.insert("failedStepIndex".into(), json!(index));
                summary.insert("failedStep".into(), json!(name));
                summary.insert("sideEffectObserved".into(), json!(effect));
            }
            if !summary.is_empty() {
                record.insert("summary".into(), Value::Object(summary));
            }
            write_audit_record(&self.env, record).ok()?.remove("auditId")
        };
        let mut step_results: Vec<Value> = Vec::with_capacity(steps.len());
        let mut step_receipts = JsonObject::new();
        let mut resource_ids = JsonObject::new();
        let mut target_ids = JsonObject::new();
        let mut control_lists = JsonObject::new();
        let mut ocr_reads = JsonObject::new();
        let mut target_reads = JsonObject::new();
        let mut saved_screenshots = JsonObject::new();
        let mut exec_dispatched = false;
        let mut side_effect_observed = false;
        let mut pending = steps.into_iter();
        while let Some(mut step) = pending.next() {
            let idx = step_results.len();
            let step_res = match bind_observation_session(&mut step, &resource_ids) {
                Ok(()) => run(&step.tool, &Value::Object(step.arguments)),
                Err(source) => failure(
                    tool, started_at, "internal_error",
                    format!("No session ID from observe.start at step {source}."),
                    "Inspect stepReceipts before retrying.",
                    skipped_plan_evidence(plan_id), false,
                ),
            };
            let ok = step_res.get("ok") == Some(&json!(true));
            side_effect_observed |= workflow_step_may_have_side_effect(&step.tool, &step_res);
            if step.tool == "exec.run" && step_res["evidence"]["dispatched"] == true {
                exec_dispatched = true;
            }
            record_workflow_resource(&mut resource_ids, idx, &step.tool, &step_res);
            if ok && step.tool == "target.list"
                && let Some(data) = step_res.get("data")
            {
                control_lists.insert(idx.to_string(), data.clone());
            }
            if ok && step.tool == "ocr.read"
                && let Some(data) = step_res.get("data")
            {
                ocr_reads.insert(idx.to_string(), data.clone());
            }
            if ok && step.tool == "target.read"
                && let Some(data) = step_res.get("data")
            {
                target_reads.insert(idx.to_string(), data.clone());
            }
            // Return only the handle, never the target payload. Unlike cleanup IDs,
            // these process-local references do not belong in the persistent audit.
            if ok && matches!(step.tool.as_str(), "target.resolve" | "observe.waitFor")
                && let Some(id) = step_res["data"]["targetId"].as_str()
            {
                target_ids.insert(idx.to_string(), json!(id));
            }
            if let Some(file) = saved_screenshot_result(&step.tool, &step_res).and_then(screenshot_file_receipt) {
                saved_screenshots.insert(idx.to_string(), file);
            }
            let mut receipt = workflow_step_receipt(idx, &step.tool, &step_res);
            let mut binding_failed = false;
            let mut target_binding_failed = false;
            if ok && step.tool == "window.list" {
                receipt["windowsCount"] = step_res["data"]["count"].clone();
            }
            if ok && matches!(step.tool.as_str(), "window.list" | "observe.waitFor")
                && let Some(bound) = bind_observation_windows(idx, &step.tool, &step_res["data"], pending.as_mut_slice())
            {
                receipt["windowBindingSatisfied"] = json!(bound);
                binding_failed = !bound;
            }
            if ok && step.tool == "target.resolve"
                && let Some(bound) = bind_workflow_targets(idx, &step_res["data"], pending.as_mut_slice())
            {
                receipt["targetBindingSatisfied"] = json!(bound);
                target_binding_failed = !bound;
                binding_failed |= !bound;
            }
            if let Some(source) = step.window_from_step {
                receipt["windowFromStep"] = json!(source);
            }
            if let Some(source) = step.session_from_step {
                receipt["sessionFromStep"] = json!(source);
                if step.always_run {
                    record_marked_stop(&mut resource_ids, idx, source, false, &step_res);
                }
            }
            if let Some(source) = step.target_from_step {
                receipt["targetFromStep"] = json!(source);
            }
            step_receipts.insert(idx.to_string(), receipt);
            step_results.push(json!({
                "index": idx,
                "tool": step.tool,
                "ok": ok,
            }));
            if !ok || binding_failed {
                run_failure_stops(idx + 1, pending, &mut resource_ids, &mut step_receipts, |args| {
                    run("observe.stop", &Value::Object(args))
                });
                let step_error = step_res.get("error");
                let code = step_error
                    .and_then(|e| e.get("code"))
                    .and_then(Value::as_str)
                    .unwrap_or(if binding_failed && !target_binding_failed { "target_not_found" } else { "internal_error" });
                let recoverable = !side_effect_observed
                    && !target_binding_failed
                    && (binding_failed || step_error.and_then(|e| e.get("recoverable")) == Some(&Value::Bool(true)));
                // A non-recoverable provider or validation error can still be retried when
                // it proves that no action was dispatched. Only retain the key when the
                // receipts show an effect (or an indeterminate attempt) that a replay could duplicate.
                let should_cache_failure = side_effect_observed;
                let audit_id = record_audit(Some((idx, &step.tool, side_effect_observed)), &resource_ids);
                let mut ev = workflow_run_evidence(plan_id, step_receipts);
                ev.insert("auditRecorded".into(), json!(audit_id.is_some()));
                if let Some(id) = audit_id {
                    ev.insert("auditId".into(), id);
                }
                ev.insert("failedStepIndex".to_string(), json!(idx));
                ev.insert("failedStep".to_string(), json!(step.tool));
                if !saved_screenshots.is_empty() {
                    ev.insert("savedScreenshots".into(), Value::Object(saved_screenshots));
                }
                if should_cache_failure && !idempotency_key.is_empty() {
                    // Cache only a bounded refusal, not a success replay or a copy of step output.
                    // The workflow reservation is held until after the record is installed.
                    let mut prior_failure = resource_ids.clone();
                    prior_failure.insert("errorCode".into(), json!(code));
                    prior_failure.insert("sideEffectObserved".into(), json!(side_effect_observed));
                    if exec_dispatched {
                        prior_failure.insert("execDispatched".into(), json!(true));
                    }
                    for field in ["failedStep", "failedStepIndex", "auditId", "auditRecorded",
                                  "savedScreenshots"] {
                        if let Some(value) = ev.get(field) {
                            prior_failure.insert(field.into(), value.clone());
                        }
                    }
                    ev.insert("idempotencyKeyConsumed".into(), json!(true));
                    let cached = if exec_dispatched {
                        CachedPlan::FailedAfterExec { plan_id: plan_id.to_string(), prior_failure }
                    } else {
                        CachedPlan::FailedWorkflow {
                            plan_id: plan_id.to_string(),
                            prior_failure,
                        }
                    };
                    self.remember_plan(
                        format!("{}{idempotency_key}", super::WORKFLOW_RUN_REPLAY_PREFIX),
                        cached,
                    );
                }
                ev.extend(resource_ids);
                return failure(
                    tool,
                    started_at,
                    code,
                    if target_binding_failed {
                        format!("targetFromStep requires a target ID from target.resolve at step {idx}.")
                    } else if binding_failed {
                        format!("windowFromStep requires one confirmed match at {} step {idx}.", step.tool)
                    } else {
                        format!("workflow.run failed at step {idx} ({}).", step.tool)
                    },
                    if binding_failed && recoverable && step.tool == "observe.waitFor" {
                        "Check searchComplete and windowMatchCount in the wait receipt's result.evidence. Refine the window query."
                    } else if binding_failed && recoverable {
                        "Check windowsCount, observationCompleted and truncated in stepReceipts. Refine the window filters."
                    } else if recoverable {
                        "Inspect evidence.stepReceipts for prior dispatch and the failed step before retrying or supplying recoveryPatches."
                    } else {
                        "Do not repeat this workflow. Inspect evidence.stepReceipts for prior dispatch and the failed step's nextAction."
                    },
                    ev,
                    recoverable,
                );
            }
        }

        let audit_id = record_audit(None, &resource_ids);

        // Replay carries historical IDs, not current approval or session state.
        let mut data = resource_ids;
        data.insert("planId".to_string(), json!(plan_id));
        data.insert("stepsRun".to_string(), json!(step_results.len()));
        data.insert("steps".to_string(), Value::Array(step_results));
        if !target_ids.is_empty() {
            data.insert("targetIds".into(), Value::Object(target_ids));
        }
        if !control_lists.is_empty() {
            data.insert("controlLists".into(), Value::Object(control_lists));
        }
        if !ocr_reads.is_empty() {
            data.insert("ocrReads".into(), Value::Object(ocr_reads));
        }
        if !target_reads.is_empty() {
            data.insert("targetReads".into(), Value::Object(target_reads));
        }
        if !saved_screenshots.is_empty() {
            data.insert("savedScreenshots".into(), Value::Object(saved_screenshots));
        }
        data.insert("replayed".to_string(), json!(false));
        let mut ev = workflow_run_evidence(plan_id, step_receipts);
        ev.insert("auditRecorded".into(), json!(audit_id.is_some()));
        // Preserve the existing empty-string auditId on an unconfirmed success write.
        let audit_id = audit_id.unwrap_or_else(|| json!(""));
        data.insert("auditId".into(), audit_id.clone());
        ev.insert("auditId".into(), audit_id);
        success(tool, started_at, data, ev)
    }
}

// A fresh workflow may return discovery rows, OCR text or target samples. Keep only metadata
// in its process-local replay record; read content is not a recovery resource.
fn workflow_replay_data(tool: &str, data: &JsonObject) -> JsonObject {
    data.iter().map(|(key, value)| {
        if tool == "workflow.run" && key == "controlLists" {
            let pages = value.as_object().into_iter().flatten().map(|(index, page)| {
                let mut metadata = control_list_metadata(page);
                metadata.insert("controlsOmitted".into(), json!(true));
                (index.clone(), Value::Object(metadata))
            }).collect();
            ("controlListSummaries".into(), Value::Object(pages))
        } else if tool == "workflow.run" && key == "ocrReads" {
            let pages = value.as_object().into_iter().flatten().map(|(index, page)| {
                (index.clone(), Value::Object(ocr_read_metadata(page)))
            }).collect();
            ("ocrReadSummaries".into(), Value::Object(pages))
        } else if tool == "workflow.run" && key == "targetReads" {
            let pages = value.as_object().into_iter().flatten().map(|(index, page)| {
                (index.clone(), Value::Object(target_read_metadata(page)))
            }).collect();
            ("targetReadSummaries".into(), Value::Object(pages))
        } else { (key.clone(), value.clone()) }
    }).collect()
}

fn control_list_metadata(data: &Value) -> JsonObject {
    data.as_object().into_iter().flatten()
        .filter(|(key, _)| key.as_str() != "controls")
        .map(|(key, value)| (key.clone(), value.clone())).collect()
}

fn ocr_read_metadata(data: &Value) -> JsonObject {
    let mut metadata: JsonObject = data.as_object().into_iter().flatten()
        .filter(|(key, _)| !matches!(key.as_str(), "lines" | "words"))
        .map(|(key, value)| (key.clone(), value.clone())).collect();
    metadata.insert("textOmitted".into(), json!(true));
    metadata
}

fn target_read_metadata(data: &Value) -> JsonObject {
    let mut metadata: JsonObject = data.as_object().into_iter().flatten()
        .filter(|(key, _)| !matches!(key.as_str(), "values" | "texts" | "rangeValues" | "scrollValues" | "textNextOffset"))
        .map(|(key, value)| (key.clone(), value.clone())).collect();
    metadata.insert("readContentOmitted".into(), json!(true));
    metadata
}

// Stop at the source on failure, before any intervening steps can have side effects.
fn bind_observation_windows(source: usize, tool: &str, data: &Value, pending: &mut [WorkflowStep]) -> Option<bool> {
    let mut consumers = pending.iter_mut().filter(|step| step.window_from_step == Some(source)).peekable();
    consumers.peek()?;
    let selected = match tool {
        // window.list reports this field only for a complete, unique match.
        "window.list" => &data["windowHandleHash"],
        // A wait can verify presence without verifying uniqueness. Never bind a request echo.
        "observe.waitFor" if data["condition"] == "window_present" && data["searchComplete"] == true
            && data["windowMatchCount"] == 1 => &data["window"]["windowHandleHash"],
        _ => return Some(false),
    };
    let Some(hash) = selected.as_str().filter(|hash| !hash.trim().is_empty()) else {
        return Some(false);
    };
    for consumer in consumers {
        consumer.arguments.insert("windowHandleHash".into(), json!(hash));
    }
    Some(true)
}

// Bind only this run's successful resolve output, never a caller-supplied fallback.
fn bind_workflow_targets(index: usize, data: &Value, pending: &mut [WorkflowStep]) -> Option<bool> {
    let consumers: Vec<_> = pending.iter_mut().filter(|step| step.target_from_step == Some(index)).collect();
    if consumers.is_empty() { return None; }
    let Some(id) = data["targetId"].as_str().filter(|id| !id.trim().is_empty()) else {
        return Some(false);
    };
    for consumer in consumers {
        let field = if consumer.tool == "target.list" { "rootTargetId" } else { "targetId" };
        consumer.arguments.insert(field.into(), json!(id));
    }
    Some(true)
}

// Never silently run a wait or resolution unscoped if a receipt lacks its ID.
fn bind_observation_session(step: &mut WorkflowStep, ids: &JsonObject) -> Result<(), usize> {
    let Some(source) = step.session_from_step else { return Ok(()) };
    let id = ids.get("observationSessionIds")
        .and_then(|sessions| sessions.get(source.to_string()))
        .and_then(Value::as_str).filter(|id| !id.trim().is_empty())
        .ok_or(source)?;
    step.arguments.insert("sessionId".into(), json!(id));
    Ok(())
}

// As with native subscription registration, direct start hashes override hints.
fn start_window(source: &WorkflowStep) -> Option<&str> {
    let start = &source.arguments;
    start.get("windowHandleHash")
        .or_else(|| start.get("hints")?.get("windowHandleHash"))
        .and_then(Value::as_str).map(str::trim)
}

fn check_workflow_resolution(
    args: &JsonObject, source: Option<&WorkflowStep>,
) -> Result<(), (String, String)> {
    let invalid = |field: &str, message: &str| Err((field.to_owned(), message.to_owned()));
    let kind = args["kind"].as_str().unwrap_or_default();
    if kind == "dom" && source.is_some() {
        return invalid("kind", "DOM targets use page selectors, not an observation session.");
    }
    let selected = crate::plan::resolve_window_hash(kind, args)
        .map_err(|err| (err.field.to_owned(), err.message.to_owned()))?;
    if let Some(source) = source {
        let window = start_window(source);
        if window.is_none() && source.window_from_step.is_none() {
            return invalid("sessionFromStep", "Set windowFromStep or a windowHandleHash on the referenced observe.start or its hints.");
        }
        if selected.zip(window).is_some_and(|(hash, window)| !hash.eq_ignore_ascii_case(window)) {
            let field = if args.get("windowHandleHash").is_some() { "windowHandleHash" } else { "query.windowHandleHash" };
            return invalid(field, "Omit the window hash or use the window from the referenced observe.start.");
        }
    }
    let bounds = args.get("bounds").map(|value| {
        crate::plan::parse_validated_bounds(value, "bounds", kind == "window-region")
    }).transpose()?;
    let guard = args.get("guardBounds").map(|value| {
        crate::plan::parse_validated_bounds(value, "guardBounds", false)
    }).transpose()?;
    match (bounds, guard) {
        (None, _) if matches!(kind, "point" | "window-region") =>
            invalid("bounds", "Point and window-region targets require bounds."),
        (Some((bounds, _)), Some((guard, _))) if !bounds.within(&guard) =>
            invalid("bounds", "target.resolve bounds must lie within guardBounds."),
        _ => Ok(()),
    }
}

fn check_workflow_visual(step: &WorkflowStep) -> Result<(), (String, String)> {
    let args = &step.arguments;
    let (args, prefix, kind) = match step.tool.as_str() {
        "target.resolve" => (args, "", args["kind"].as_str()),
        "automation.step" => {
            let Some(resolve) = args.get("resolve").and_then(Value::as_object) else { return Ok(()) };
            (resolve, "resolve.", resolve.get("kind").and_then(Value::as_str))
        }
        "observe.waitFor" => {
            let kind = match args["condition"].as_str() {
                Some("image_present" | "image_absent") => "image",
                Some("text_present" | "text_absent") => "ocr",
                Some("frame_changed") => "frame_changed",
                _ => return Ok(()),
            };
            if args.contains_key("sessionId") {
                return Err(("sessionId".into(), "Visual waits require a window hash, not a UIA session.".into()));
            }
            if args.get("query").is_some_and(|query| query.get("processId").is_some()) {
                return Err(("query.processId".into(), "Only window waits support query.processId.".into()));
            }
            (args, "", Some(kind))
        }
        _ => return Ok(()),
    };
    let Some(kind @ ("ocr" | "text" | "image" | "frame_changed")) = kind else { return Ok(()) };
    let window = crate::plan::resolve_window_hash(kind, args)
        .map_err(|err| (format!("{prefix}{}", err.field), err.message.to_owned()))?;
    if let Some(session) = args.get("sessionId") {
        if !session.as_str().is_some_and(|id| !id.trim().is_empty()) {
            return Err((format!("{prefix}sessionId"), "The session ID must be a non-empty string.".into()));
        }
    } else if window.is_none() && step.session_from_step.is_none() && step.window_from_step.is_none() {
        return Err((format!("{prefix}windowHandleHash"), "Supply a windowHandleHash for this visual query.".into()));
    }
    let empty = JsonObject::new();
    let query = args.get("query").and_then(Value::as_object).unwrap_or(&empty);
    let result = match kind {
        "frame_changed" => return super::core_tools::frame_wait_region(query).map(|_| ()).map_err(|path| {
            (path.trim_start_matches("$.").to_owned(), "Use a frame region whose right and bottom edges fit in u32.".into())
        }),
        "image" => crate::providers::vision::check_image_query(query),
        _ => crate::providers::ocr::check_ocr_query(query),
    };
    result.map_err(|err| {
        let path = err.payload.get("inputPath").and_then(Value::as_str).unwrap_or("$.query");
        (format!("{prefix}{}", path.trim_start_matches("$.")), err.message)
    })
}

fn check_bound_observation(
    step: &WorkflowStep, source: &WorkflowStep,
) -> Result<(), (String, String)> {
    use super::core_tools::{WAIT_EVENT_FALLBACK_MS, WAIT_INTERVAL_MS, native_wait_condition};

    let tool = step.tool.as_str();
    let args = &step.arguments;
    let invalid = |field: &str, message: &str| Err((field.to_owned(), message.to_owned()));
    let start = &source.arguments;
    let window = start_window(source);
    let scoped = window.is_some() || source.window_from_step.is_some();
    if tool == "observe.snapshot" && args.get("includeFrameDiff") == Some(&Value::Bool(true))
        && args.get("windowHandleHash").is_none() && !scoped
    {
        return invalid("windowHandleHash", "Set windowHandleHash on observe.snapshot or the referenced observe.start, or omit includeFrameDiff.");
    }
    if tool != "observe.waitFor" {
        return Ok(());
    }
    if !native_wait_condition(args["condition"].as_str().unwrap_or_default()) {
        return invalid("condition", "A bound wait requires uia_present, uia_absent, uia_toggle_state, uia_expansion_state, uia_range_value, uia_value_equals, uia_enabled, uia_disabled, uia_onscreen, uia_offscreen, uia_selected or uia_unselected.");
    }
    if !scoped || start.get("includeUiaEvents") != Some(&Value::Bool(true)) {
        return invalid("sessionFromStep", "Reference an observe.start with includeUiaEvents=true and a target window.");
    }
    for (field, selected) in [("windowHandleHash", args.get("windowHandleHash")),
                              ("query.windowHandleHash", args.get("query").and_then(|q| q.get("windowHandleHash")))] {
        if selected.and_then(Value::as_str).zip(window).is_some_and(|(hash, window)| !hash.trim().eq_ignore_ascii_case(window)) {
            return invalid(field, "Omit the window hash or use the window from the referenced observe.start.");
        }
    }
    // JSON Schema accepts integral floats as integers, as does the wait runtime.
    let interval = args.get("intervalMs").and_then(Value::as_f64).unwrap_or(WAIT_INTERVAL_MS as f64);
    let fallback = args.get("eventFallbackMs").and_then(Value::as_f64).unwrap_or(WAIT_EVENT_FALLBACK_MS as f64);
    if fallback < interval {
        return invalid("eventFallbackMs", "eventFallbackMs must be at least intervalMs for native UIA waiting.");
    }
    Ok(())
}

// Only static plan checks belong here. A preceding step may still create a replay receipt.
fn check_nested_automation(args: &JsonObject) -> Result<(), (&'static str, String, String)> {
    let plan = build_automation_plan_checked(args)
        .map_err(|err| ("validation_failed", err.input_path, err.message))?;
    if let Some(field) = plan.exceeded_budget_field() {
        return Err(("budget_exceeded", field.into(), "Plan exceeds its step or screenshot budget.".into()));
    }
    let expected = args.get("expectedPlanId").and_then(Value::as_str).unwrap_or("").trim();
    if !plan.matches_expected_id(expected) {
        return Err(("validation_failed", "$.expectedPlanId".into(), "Expected plan ID does not match.".into()));
    }
    Ok(())
}

// Share only runtime-issued recovery handles between replies, cached refusals and audit summaries.
fn record_workflow_resource(ids: &mut JsonObject, index: usize, tool: &str, result: &JsonObject) {
    let (field, id) = match (tool, result["ok"] == true) {
        ("admin.request", true) => ("adminRequestIds", &result["data"]["requestId"]),
        ("observe.start", true) => ("observationSessionIds", &result["data"]["sessionId"]),
        ("observe.start", false) => {
            // A failed start can retain a cleanup lease without ever storing a live session.
            if let Some(ev) = result.get("evidence")
                && ev["nativeCleanupRetryAvailable"] == true
                && let Some(id) = ev["sessionId"].as_str()
            {
                ids.insert("observationCleanupSessionId".into(), json!(id));
            }
            return;
        }
        _ => return,
    };
    ids.entry(field).or_insert_with(|| json!({}))[index.to_string()] = id.clone();
}

// Only successful starts populate observationSessionIds. A failed registration's
// cleanup lease is separate and must never be substituted for a bound session.
fn run_failure_stops(
    offset: usize, pending: impl Iterator<Item = WorkflowStep>, resources: &mut JsonObject,
    receipts: &mut JsonObject, mut stop: impl FnMut(JsonObject) -> JsonObject,
) {
    for (index, mut step) in (offset..).zip(pending) {
        if !step.always_run { continue; }
        let Some(source) = step.session_from_step else { continue };
        if bind_observation_session(&mut step, resources).is_err() { continue; }
        let result = stop(step.arguments);
        record_marked_stop(resources, index, source, true, &result);
        let mut receipt = workflow_step_receipt(index, &step.tool, &result);
        receipt["sessionFromStep"] = json!(source);
        receipt["afterFailure"] = json!(true);
        receipts.insert(index.to_string(), receipt);
    }
}

// The audit and refused retries retain only the outcome, not the native status or message.
fn record_marked_stop(
    resources: &mut JsonObject, index: usize, source: usize, after_failure: bool, result: &JsonObject,
) {
    let mut summary = json!({
        "sessionFromStep":source, "afterFailure":after_failure, "ok":result["ok"],
    });
    for key in ["releasedBuffers", "nativeHandlerRemovalAcknowledged"] {
        if let Some(value) = result.get("evidence").and_then(|ev| ev[key].as_bool()) {
            summary[key] = json!(value);
        }
    }
    if let Some(code) = result.get("error").and_then(|err| err["code"].as_str()) {
        summary["errorCode"] = json!(code);
    }
    resources.entry("observationStops").or_insert_with(|| json!({}))[index.to_string()] = summary;
}

fn workflow_step_receipt(index: usize, tool: &str, result: &JsonObject) -> Value {
    let mut receipt = JsonObject::new();
    if tool == "target.list" && let Some(data) = result.get("data") {
        receipt.insert("controlList".into(), Value::Object(control_list_metadata(data)));
    }
    if tool == "ocr.read" && let Some(data) = result.get("data") {
        receipt.insert("ocrRead".into(), Value::Object(ocr_read_metadata(data)));
    }
    // Preserve read progress for both explicit session IDs and step bindings.
    if matches!(tool, "observe.snapshot" | "observe.events")
        && let Some(data) = result.get("data")
    {
        for key in ["eventCursor", "nextCursor", "totalEvents", "missedEvents"] {
            if let Some(value) = data.get(key) {
                receipt.insert(key.to_owned(), value.clone());
            }
        }
    }
    // Filter before cloning: large screenshot data must not be copied into workflow evidence.
    let result = result
        .iter()
        .filter(|(key, _)| key.as_str() != "data")
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    receipt.insert("index".to_string(), json!(index));
    receipt.insert("tool".to_string(), json!(tool));
    receipt.insert("result".to_string(), Value::Object(result));
    Value::Object(receipt)
}

// A nested automation replay carries historical data but did not save another file.
fn saved_screenshot_result<'a>(tool_name: &str, result: &'a JsonObject) -> Option<&'a JsonObject> {
    let capture = match tool_name {
        "screenshot.capture" => result,
        "automation.step" => result.get("evidence")?.get("screenshotResult")?.as_object()?,
        _ => return None,
    };
    // A completed staging file can still fail to commit. Inline reads, even
    // failed ones, start only after the PNG was saved to its final path.
    let saved = capture.get("ok") == Some(&Value::Bool(true))
        || capture.get("evidence").is_some_and(|ev| {
            ev.get("captureOutputCompleted") == Some(&Value::Bool(true))
                && ev.get("pngReadAttempted") == Some(&Value::Bool(true))
        });
    saved.then_some(capture)
}

fn screenshot_file_receipt(capture: &JsonObject) -> Option<Value> {
    // Keep the generated name and the original frame status, never the runtime
    // directory or pixels. Replay does not reopen or revalidate the file.
    let payload = capture.get("data").or_else(|| capture.get("evidence"))?;
    let path = std::path::Path::new(payload.get("path")?.as_str()?);
    let mut file = json!({
        "fileName": path.file_name()?.to_str()?,
        "captureReliable": payload["captureReliable"].as_bool(),
    });
    if let Some(placeholder) = payload["pngPlaceholder"].as_bool() {
        file["pngPlaceholder"] = json!(placeholder);
    }
    if let Some(region) = payload.get("captureRegion") {
        file["captureRegion"] = region.clone();
    }
    if let Some(reason) = payload["pngReadFailureReason"].as_str() {
        file["pngReadFailureReason"] = json!(reason);
    }
    Some(file)
}

fn workflow_step_may_have_side_effect(tool_name: &str, result: &JsonObject) -> bool {
    if matches!(tool_name, "observe.waitFor" | "target.resolve") {
        // Visual queries can wake a window without dispatching input. Passive reads
        // can report session IDs or unrelated desktop changes; neither implies a wake.
        return result.get("evidence").is_some_and(|evidence| {
            let has_wake = |sample: &Value| {
                ["minimizedWakeAttempted", "minimizedWakeApplied", "wokeFromMinimized"]
                    .iter()
                    .any(|key| sample.get(*key) == Some(&Value::Bool(true)))
            };
            // A failed wait can retain the earlier wake only in lastObservation.
            has_wake(evidence) || (tool_name == "observe.waitFor"
                && evidence.get("lastObservation").is_some_and(has_wake))
        });
    }
    if matches!(tool_name, "observe.events" | "observe.snapshot") {
        // A later drain failure does not undo an already applied refresh.
        return result.get("evidence").is_some_and(|evidence| {
            ["windowRefreshApplied", "nativeEventBufferDrained"]
                .iter()
                .any(|key| evidence.get(*key) == Some(&Value::Bool(true)))
                || evidence.get("frameObservation").is_some_and(Value::is_object)
        });
    }
    if saved_screenshot_result(tool_name, result).is_some() {
        return true;
    }
    if result.get("ok") == Some(&Value::Bool(true))
        && matches!(
            tool_name,
            "observe.start"
                | "observe.stop"
                | "clipboard.set"
                | "window.focus"
                | "window.restore"
                | "window.setBounds"
                | "action.click"
                | "action.scroll"
                | "action.interact"
                | "action.setValue"
                | "action.select"
                | "input.type"
                | "input.key"
                | "pointer.move"
                | "pointer.click"
                | "exec.run"
                | "admin.request"
        )
    {
        return true;
    }
    if tool_name == "window.isolation"
        && result.get("ok") == Some(&Value::Bool(true))
        && result
            .get("data")
            .and_then(|data| data.get("action"))
            .and_then(Value::as_str)
            == Some("move_to_desktop")
    {
        return true;
    }
    if tool_name == "exec.run"
        && let Some(dispatched) = result
            .get("evidence")
            .and_then(|evidence| evidence.get("dispatched"))
            .and_then(Value::as_bool)
    {
        // processSpawnAttempted records entering Command::spawn, not a process start.
        // Trust explicit dispatch evidence; retain the conservative fallback when absent.
        return dispatched;
    }

    if !matches!(
        tool_name,
        "automation.step"
            | "observe.start"
            | "observe.stop"
            | "observe.snapshot"
            | "observe.events"
            | "clipboard.set"
            | "window.focus"
            | "window.restore"
            | "window.setBounds"
            | "window.isolation"
            | "action.click"
            | "action.scroll"
            | "action.interact"
            | "action.setValue"
            | "action.select"
            | "input.type"
            | "input.key"
            | "pointer.move"
            | "pointer.click"
            | "screenshot.capture"
            | "exec.run"
            | "admin.request"
            | "maa.run"
    ) {
        return false;
    }

    result.values().any(workflow_receipt_may_have_side_effect)
}

fn workflow_receipt_may_have_side_effect(value: &Value) -> bool {
    match value {
        Value::Object(fields) => {
            // exec.run records that it attempted to spawn before calling
            // the OS. A spawn error reports dispatched=false, which is a
            // confirmed no-dispatch result and remains safe to retry. Do not
            // let the bookkeeping flag alone turn that failed pre-dispatch
            // attempt into a consumed workflow.
            let dispatch_was_rejected = fields.get("dispatched") == Some(&Value::Bool(false));
            fields.iter().any(|(field, value)| {
                let indicates_effect = match field.as_str() {
                    "dispatched"
                    | "systemInputDispatched"
                    | "requestCreated"
                    | "clipboardEmptied"
                    | "wroteText"
                    | "pointerMoved"
                    | "pointerClicked"
                    | "keyboardInput"
                    | "foregroundChanged"
                    | "restoreApplied"
                    | "desktopChanged"
                    | "moved"
                    | "requestSubmitted"
                    | "requestExecutionStarted"
                    | "pipelineExecuted"
                    | "minimizedWakeAttempted"
                    | "wokeFromMinimized"
                    | "windowStateChanged"
                    | "domFocusCallAttempted"
                    | "nativeEventBufferDrained" => value == &Value::Bool(true),
                    "dispatchPrimitiveAttempts"
                    | "cleanupPrimitiveAttempts"
                    | "inputEventsInserted" => value.as_u64().is_some_and(|count| count > 0),
                    "processSpawnAttempted" => value == &Value::Bool(true) && !dispatch_was_rejected,
                    "requestId" | "sessionId" => {
                        value.as_str().is_some_and(|id| !id.trim().is_empty())
                    }
                    _ => false,
                };
                indicates_effect || workflow_receipt_may_have_side_effect(value)
            })
        }
        Value::Array(values) => values.iter().any(workflow_receipt_may_have_side_effect),
        _ => false,
    }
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
    automation_step_stage_evidence_with_verify(plan_id, resolve_result, action_result, None, None, None)
}

fn automation_step_stage_evidence_with_verify(
    plan_id: &str,
    resolve_result: &JsonObject,
    action_result: Option<&JsonObject>,
    preview_result: Option<&JsonObject>,
    condition_result: Option<&JsonObject>,
    screenshot_result: Option<&JsonObject>,
) -> JsonObject {
    let mut evidence = JsonObject::new();
    evidence.insert("planId".to_string(), json!(plan_id));
    evidence.insert("nativeRuntime".to_string(), json!("rust"));
    // Keep stage endpoints separate; later action safety must not replace resolve observations.
    let steps_run = 1 + [action_result, preview_result, condition_result, screenshot_result]
        .into_iter().flatten().count();
    evidence.insert("stepsRun".to_string(), json!(steps_run));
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
    if let Some(condition) = condition_result {
        let confirmed = condition.get("ok") == Some(&Value::Bool(true))
            && condition["evidence"]["conditionVerified"] == true;
        evidence.insert("conditionVerified".into(), json!(confirmed));
        evidence.insert("verified".into(), json!(false));
        evidence.insert("conditionResult".into(), Value::Object(condition.clone()));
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
    fn workflow_control_lists_return_rows_only_on_fresh_standard_responses() {
        let runtime = Runtime::new(crate::RuntimeEnv::new());
        let workflow = crate::catalog::tool_by_name("workflow.run").unwrap();
        let list = crate::catalog::tool_by_name("target.list").unwrap();
        let page = runtime.target_list(&list, crate::result::now_ms(),
            &json!({"windowHandleHash":"fixture","offset":20,"limit":1}),
            |_, _, _, _, _| Ok((vec![json!({"name":"private label","runtimeIdHash":"selector"})],
                json!({"searchComplete":false,"truncated":true,"truncationReason":"result_limit"}).as_object().unwrap().clone())));
        let data = json!({"controlLists":{"1":page["data"]},"planId":"plan"}).as_object().unwrap().clone();
        let receipt = workflow_step_receipt(1, "target.list", &page);
        assert_eq!(receipt["controlList"]["nextOffset"], 21);
        assert_eq!(receipt["controlList"]["count"], 1);
        let raw = success(&workflow, crate::result::now_ms(), data.clone(),
            workflow_run_evidence("plan", json!({"1":receipt}).as_object().unwrap().clone()));
        for level in ["standard","debug","summary"] {
            let view = crate::result::apply_evidence_level(raw.clone(), Some(level), None);
            assert_eq!(view["summary"]["controlLists"]["1"]["controlsCount"], 1);
            assert!(!serde_json::to_string(&view["summary"]).unwrap().contains("private label"));
            assert!(!serde_json::to_string(&view["evidence"]).unwrap().contains("private label"));
            assert_eq!(view.get("data").is_some(), level != "summary");
        }
        let fresh = runtime.run_idempotent_plan(&workflow, crate::result::now_ms(),
            "control-list", "plan", false, || raw);
        assert_eq!(fresh["data"]["controlLists"]["1"]["controls"][0]["name"], "private label");
        {
            let state = runtime.state.read().unwrap();
            let CachedPlan::Completed {record,..} = state.cached_plans.values().next().unwrap() else { panic!("completed replay record") };
            let encoded = serde_json::to_string(&record.data).unwrap();
            assert!(!encoded.contains("private label"));
            assert!(!encoded.contains("selector"));
        }
        let replay = runtime.run_idempotent_plan(&workflow, crate::result::now_ms(),
            "control-list", "plan", true, || panic!("must not enumerate again"));
        assert_eq!(replay["data"]["replayed"], true);
        assert_eq!(replay["data"]["controlListSummaries"]["1"]["controlsOmitted"], true);
        assert_eq!(replay["data"]["controlListSummaries"]["1"]["nextOffset"], 21);
        assert!(replay["data"].get("controlLists").is_none());
        assert_eq!(workflow_replay_data("automation.step", &data), data);
    }

    #[test]
    fn workflow_ocr_reads_return_text_only_on_fresh_standard_responses() {
        let runtime = Runtime::new(crate::RuntimeEnv::new());
        let workflow = crate::catalog::tool_by_name("workflow.run").unwrap();
        let read = crate::catalog::tool_by_name("ocr.read").unwrap();
        let mut pages = JsonObject::new();
        let mut receipts = JsonObject::new();
        for (index, granularity, items_key) in [(1, "line", "lines"), (2, "word", "words")] {
            let page = runtime.ocr_read(&read, crate::result::now_ms(),
                &json!({"windowHandleHash":"fixture","granularity":granularity,"offset":2,"limit":1}),
                |_| Ok((vec![json!({"index":2,"text":"fixture-recognized-content","textTruncated":false,
                    "frameBounds":{"left":1,"top":2,"width":3,"height":4},"lineIndex":0,"wordIndex":2})],
                    json!({"language":"en-US","granularity":granularity,"offset":2,"limitedTo":1,
                        "totalLines":8,"totalWords":12,"nextOffset":3,"truncated":true,"textTruncated":false})
                        .as_object().unwrap().clone())));
            assert_eq!(page["ok"], true);
            assert_eq!(page["data"][items_key][0]["text"], "fixture-recognized-content");
            let receipt = workflow_step_receipt(index, "ocr.read", &page);
            assert_eq!(receipt["ocrRead"]["textOmitted"], true);
            assert_eq!(receipt["ocrRead"]["nextOffset"], 3);
            assert!(!serde_json::to_string(&receipt).unwrap().contains("fixture-recognized-content"));
            pages.insert(index.to_string(), page["data"].clone());
            receipts.insert(index.to_string(), receipt);
        }
        let data = json!({"ocrReads":pages,"planId":"ocr-plan"}).as_object().unwrap().clone();
        let raw = success(&workflow, crate::result::now_ms(), data.clone(),
            workflow_run_evidence("ocr-plan", receipts));
        for level in ["standard", "debug", "summary"] {
            let view = crate::result::apply_evidence_level(raw.clone(), Some(level), None);
            assert_eq!(view["summary"]["ocrReads"]["1"]["linesCount"], 1);
            assert_eq!(view["summary"]["ocrReads"]["2"]["wordsCount"], 1);
            for field in ["summary", "evidence"] {
                assert!(!serde_json::to_string(&view[field]).unwrap().contains("fixture-recognized-content"));
            }
            assert_eq!(view.get("data").is_some(), level != "summary");
            if level != "summary" {
                assert_eq!(view["data"]["ocrReads"]["1"]["lines"][0]["text"], "fixture-recognized-content");
                assert_eq!(view["data"]["ocrReads"]["2"]["words"][0]["text"], "fixture-recognized-content");
            }
        }
        let fresh = runtime.run_idempotent_plan(&workflow, crate::result::now_ms(),
            "ocr-read", "ocr-plan", false, || raw);
        assert!(serde_json::to_string(&fresh["data"]).unwrap().contains("fixture-recognized-content"));
        {
            let state = runtime.state.read().unwrap();
            let CachedPlan::Completed {record,..} = state.cached_plans.values().next().unwrap() else { panic!("completed replay record") };
            assert!(!serde_json::to_string(&record.data).unwrap().contains("fixture-recognized-content"));
        }
        let replay = runtime.run_idempotent_plan(&workflow, crate::result::now_ms(),
            "ocr-read", "ocr-plan", true, || panic!("must not capture or recognize again"));
        assert_eq!(replay["data"]["replayed"], true);
        assert!(replay["data"].get("ocrReads").is_none());
        assert!(!serde_json::to_string(&replay).unwrap().contains("fixture-recognized-content"));
        for index in ["1", "2"] {
            let metadata = &replay["data"]["ocrReadSummaries"][index];
            assert_eq!(metadata["textOmitted"], true);
            assert_eq!(metadata["count"], 1);
            assert_eq!(metadata["offset"], 2);
            assert_eq!(metadata["nextOffset"], 3);
            assert!(metadata.get("lines").is_none());
            assert!(metadata.get("words").is_none());
        }
        assert_eq!(workflow_replay_data("automation.step", &data), data);
    }

    #[test]
    fn workflow_ocr_execution_binds_once_and_keeps_read_content_out_of_audit() {
        for source in ["window.list", "observe.waitFor"] {
            for outcome in ["success", "later-failure", "ocr-failure", "nonunique"] {
                let dir = TestWorkflowRuntimeDirectory::new("workflow-ocr-output");
                let env = crate::RuntimeEnv::from([("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string())]);
                let runtime = Runtime::new(env);
                let workflow = crate::catalog::tool_by_name("workflow.run").unwrap();
                let lookup = if source == "window.list" {
                    json!({"tool":source,"arguments":{"processId":42}})
                } else {
                    json!({"tool":source,"arguments":{"condition":"window_present","query":{"processId":42}}})
                };
                let args = json!({"steps":[lookup,
                    {"tool":"ocr.read","windowFromStep":0,"arguments":{"limit":1}},
                    {"tool":"health"}]});
                let plan = build_workflow_plan_checked(args.as_object().unwrap()).unwrap();
                let mut ocr_calls = 0;
                let mut later_calls = 0;
                let result = runtime.run_idempotent_plan(&workflow, crate::result::now_ms(),
                    "ocr-execution", &plan.current_plan_id, false, || {
                        runtime.execute_workflow_plan_with(&workflow, crate::result::now_ms(),
                            &plan.current_plan_id, plan.steps.clone(), "ocr-execution", "", |name, args| {
                                let definition = crate::catalog::tool_by_name(name).unwrap();
                                match name {
                                    "window.list" | "observe.waitFor" => {
                                        let mut data = json!({"count":1,"condition":"window_present","searchComplete":true,
                                            "windowMatchCount":1,"window":{"windowHandleHash":"fixture-window"}});
                                        if outcome != "nonunique" { data["windowHandleHash"] = json!("fixture-window"); }
                                        else { data["windowMatchCount"] = json!(2); }
                                        success(&definition, 0, data.as_object().unwrap().clone(), JsonObject::new())
                                    }
                                    "ocr.read" => {
                                        ocr_calls += 1;
                                        assert_eq!(args["windowHandleHash"], "fixture-window");
                                        runtime.ocr_read(&definition, 0, args, |_| {
                                            if outcome == "ocr-failure" {
                                                Err(crate::providers::ProviderError::new("provider_unavailable", "fixture OCR failure", JsonObject::new()))
                                            } else {
                                                Ok((vec![json!({"text":"fixture-workflow-ocr-body","index":0})],
                                                    json!({"granularity":"line","offset":0,"limitedTo":1,"totalLines":2,
                                                        "truncated":true,"nextOffset":1,"textTruncated":true})
                                                        .as_object().unwrap().clone()))
                                            }
                                        })
                                    }
                                    "health" => {
                                        later_calls += 1;
                                        if outcome == "later-failure" {
                                            failure(&definition, 0, "provider_unavailable", "fixture later failure",
                                                "Inspect the fixture.", JsonObject::new(), false)
                                        } else { success(&definition, 0, JsonObject::new(), JsonObject::new()) }
                                    }
                                    _ => panic!("unexpected tool {name}"),
                                }
                            })
                    });
                assert_eq!(result["ok"], outcome == "success");
                assert_eq!(ocr_calls, usize::from(outcome != "nonunique"));
                assert_eq!(later_calls, usize::from(matches!(outcome, "success" | "later-failure")));
                assert_eq!(result["evidence"]["auditRecorded"], true);
                let records = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
                assert_eq!(records.lines().count(), 1);
                assert!(!records.contains("fixture-workflow-ocr-body"));
                assert!(!serde_json::to_string(&result["evidence"]).unwrap().contains("fixture-workflow-ocr-body"));
                if outcome == "success" {
                    assert_eq!(result["data"]["ocrReads"]["1"]["lines"][0]["text"], "fixture-workflow-ocr-body");
                    let replay = runtime.run_idempotent_plan(&workflow, crate::result::now_ms(),
                        "ocr-execution", &plan.current_plan_id, true, || panic!("must not execute twice"));
                    assert_eq!(replay["data"]["ocrReadSummaries"]["1"]["textOmitted"], true);
                    assert_eq!(replay["data"]["ocrReadSummaries"]["1"]["textTruncated"], true);
                    assert!(!serde_json::to_string(&replay).unwrap().contains("fixture-workflow-ocr-body"));
                    assert_eq!(ocr_calls, 1);
                } else {
                    assert!(result.get("data").is_none());
                    assert!(!serde_json::to_string(&result).unwrap().contains("fixture-workflow-ocr-body"));
                }
            }
        }
    }

    #[test]
    fn window_bounds_workflow_tracks_acknowledged_and_unconfirmed_dispatch() {
        for (evidence, expected) in [
            (json!({"dispatched":false,"dispatchPrimitiveAttempts":0}), false),
            (json!({"dispatched":true,"boundsMatched":false}), true),
            (json!({"dispatched":null,"dispatchPrimitiveAttempts":1}), true),
        ] {
            let result = json!({"ok":false,"evidence":evidence});
            assert_eq!(workflow_step_may_have_side_effect("window.setBounds", result.as_object().unwrap()), expected);
        }
        let noop = json!({"ok":true,"evidence":{"dispatched":false,"boundsAlreadyMatched":true}});
        assert!(workflow_step_may_have_side_effect("window.setBounds", noop.as_object().unwrap()));
    }

    #[test]
    fn dom_list_projects_candidates_only_into_direct_data_without_caching() {
        let runtime = Runtime::new(RuntimeEnv::from([("DOM_LIST_FIXTURE".into(), "present".into())]));
        let tool = crate::catalog::tool_by_name("dom.list").unwrap();
        let original = json!({"kind":"point","marker":"preserved"}).as_object().unwrap().clone();
        runtime.set_target("existing", original.clone());
        let stored_at = runtime.cached_target("existing").unwrap().stored_at;
        let args = json!({"selector":"input","offset":1,"limit":1});
        let candidate = json!({"index":1,"tagName":"INPUT","inputType":"text","role":"",
            "isEnabled":true,"isReadOnly":false,"locatorKind":"structural",
            "resolve":{"kind":"dom","query":{"selector":":root > :nth-child(2) > :nth-child(3)","pageId":"fixture-page"}}});
        let result = runtime.dom_list(&tool, 0, args.as_object().unwrap(), |env, query| {
            assert_eq!(env.get("DOM_LIST_FIXTURE").map(String::as_str), Some("present"));
            assert_eq!(query, args.as_object().unwrap());
            Ok(json!({"provider":"dom","route":"dom-script","candidates":[candidate],
                "count":1,"offset":1,"limitedTo":1,"nextOffset":2,
                "searchComplete":false,"truncated":true,"truncationReason":"result_limit",
                "domPageMatched":true,"domEvaluateAttempted":true,"observationCompleted":true})
                .as_object().unwrap().clone())
        });
        assert_eq!(result["ok"], true);
        assert_eq!(result["data"]["candidates"], json!([candidate]));
        for key in ["count","offset","limitedTo","nextOffset","searchComplete","truncated","truncationReason"] {
            assert_eq!(result["data"][key], result["evidence"][key], "{key}");
        }
        for key in ["targetStored","dispatched","verified"] {
            assert_eq!(result["evidence"][key], false);
        }
        assert!(result["evidence"].get("candidates").is_none());
        assert!(!serde_json::to_string(&result["evidence"]).unwrap().contains("fixture-page"));
        for level in ["standard", "debug"] {
            let view = crate::result::apply_evidence_level(result.clone(), Some(level), None);
            assert_eq!(view["data"]["candidates"][0], candidate);
        }
        let receipt = workflow_step_receipt(0, "dom.list", &result);
        assert!(receipt["result"].get("data").is_none());
        assert_eq!(receipt["result"]["evidence"]["nextOffset"], 2);
        let encoded_receipt = serde_json::to_string(&receipt).unwrap();
        assert!(!encoded_receipt.contains("fixture-page") && !encoded_receipt.contains("nth-child"));
        let summary = crate::result::apply_evidence_level(result, Some("summary"), None);
        assert_eq!(summary["summary"]["candidatesCount"], 1);
        assert_eq!(summary["summary"]["nextOffset"], 2);
        let encoded = serde_json::to_string(&summary).unwrap();
        assert!(!encoded.contains("fixture-page") && !encoded.contains("nth-child"));
        assert_eq!(runtime.state.read().unwrap().targets.len(), 1);
        assert_eq!(runtime.get_target("existing"), Some(original));
        assert_eq!(runtime.cached_target("existing").unwrap().stored_at, stored_at);
    }

    #[test]
    fn dom_list_validates_before_provider_and_keeps_failure_candidates_out_of_evidence() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("dom.list").unwrap();
        for (field, value) in [("selector",json!(1)), ("pageId",Value::Null),
            ("offset",json!(2000)), ("offset",json!(-1)), ("limit",json!(0)),
            ("limit",json!(51)), ("timeoutMs",json!(49)), ("timeoutMs",json!(5001))] {
            let mut args = json!({"selector":"input"});
            args[field] = value;
            let invalid = runtime.dom_list(&tool, 0, args.as_object().unwrap(), |_,_| panic!("invalid request reached DOM provider"));
            assert_eq!(invalid["error"]["code"], "validation_failed");
            assert_eq!(invalid["evidence"]["inputPath"], format!("$.{field}"));
            for key in ["domPageMatched","domEvaluateAttempted","domEvaluateResultReceived","targetStored",
                "observationCompleted","dispatched","verified"] {
                assert_eq!(invalid["evidence"][key], false, "{key}");
            }
        }
        let failed = runtime.dom_list(&tool, 0, json!({"selector":"input"}).as_object().unwrap(), |_,_| {
            Err(ProviderError::new("provider_unavailable", "DOM listing failed.", json!({
                "degradedReason":"dom_list_transport_failed","domEvaluateAttempted":true,
                "candidates":[{"resolve":{"query":{"selector":"synthetic-private-locator"}}}]
            }).as_object().unwrap().clone()))
        });
        assert_eq!(failed["error"]["code"], "provider_unavailable");
        assert_eq!(failed["evidence"]["degradedReason"], "dom_list_transport_failed");
        assert_eq!(failed["evidence"]["domEvaluateAttempted"], true);
        assert!(!serde_json::to_string(&failed).unwrap().contains("synthetic-private-locator"));
        assert!(!failed.contains_key("data"));
        assert!(runtime.state.read().unwrap().targets.is_empty());
        let enabled = Runtime::new(RuntimeEnv::from([("WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER".into(), "1".into())]));
        let invalid = enabled.run_tool("dom.list", &json!({"selector":"input","unknown":true}));
        assert_eq!(invalid["error"]["code"], "validation_failed");
        assert_eq!(invalid["evidence"]["inputPath"], "$.unknown");
        assert_eq!(invalid["evidence"]["domEvaluateAttempted"], false);
        assert_eq!(invalid["evidence"]["targetStored"], false);
    }

    struct TestWorkflowRuntimeDirectory(std::path::PathBuf);

    impl TestWorkflowRuntimeDirectory {
        fn new(name: &str) -> Self {
            let path = std::env::current_dir()
                .expect("test cwd")
                .join(format!(".tmp-wcm-rust-test-{name}-{}", crate::trace_id()));
            Self(path)
        }

        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for TestWorkflowRuntimeDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn point_plan() -> Value {
        json!({
            "resolve": {"kind":"point", "bounds":{"left":5,"top":5,"width":10,"height":10}},
            "action": {"type":"preview"}, "idempotencyKey":"shared"
        })
    }

    #[test]
    fn workflow_disabled_step_blocks_preview_and_execution_before_any_side_effects() {
        let dir = TestWorkflowRuntimeDirectory::new("workflow-capability-preflight");
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string());
        let runtime = Runtime::new(env.clone());
        let mut args = json!({
            "steps": [
                {"tool":"target.resolve", "arguments":point_plan()["resolve"]},
                {"tool":"audit.query"}
            ],
            "idempotencyKey":"preflight"
        });
        for preview in [true, false] {
            args["dryRun"] = json!(preview);
            let blocked = runtime.run_tool("workflow.run", &args);
            assert_eq!(blocked["error"]["code"], "capability_disabled");
            let evidence = &blocked["evidence"];
            assert_eq!(evidence["stepsRun"], 0);
            assert_eq!(evidence["dispatched"], false);
            assert_eq!(evidence["inputPath"], "$.steps[1].tool");
            assert_eq!(evidence["failedStepIndex"], 1);
            assert_eq!(evidence["failedStep"], "audit.query");
            assert_eq!(evidence["enableEnv"], "WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY");
            assert!(evidence.get("stepReceipts").is_none());
            assert!(!dir.path().exists());
            let state = runtime.state.read().unwrap();
            assert!(state.targets.is_empty());
            assert!(state.in_flight_plans.is_empty());
            assert!(state.cached_plans.is_empty());
        }

        // audit.query requires its explicit switch even in dev-auto.
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY".into(), "1".into());
        let enabled = Runtime::new(env);
        args["dryRun"] = json!(true);
        let preview = enabled.run_tool("workflow.run", &args);
        assert_eq!(preview["ok"], true);
        assert!(!dir.path().exists());
        args["expectedPlanId"] = preview["data"]["planId"].clone();
        args["dryRun"] = json!(false);
        let result = enabled.run_tool("workflow.run", &args);
        assert_eq!(result["ok"], true);
        assert_eq!(result["evidence"]["stepsRun"], 2);
        assert_eq!(enabled.state.read().unwrap().targets.len(), 1);
    }

    #[test]
    fn workflow_bound_resolution_checks_patched_scope_and_geometry_before_start() {
        let dir = TestWorkflowRuntimeDirectory::new("workflow-bound-target");
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string());
        let runtime = Runtime::new(env);
        let plan = json!({"steps":[
            {"tool":"observe.start", "arguments":{"includeWindowSummary":false,"hints":{"windowHandleHash":" Fixture "}}},
            {"tool":"target.resolve", "sessionFromStep":0, "arguments":{"kind":"uia"}},
            {"tool":"observe.stop", "sessionFromStep":0}
        ]});
        let point = json!({"left":1,"top":2,"width":0,"height":0});
        for (index, patch, field) in [
            (0, json!({"hints":{}}), "sessionFromStep"),
            (1, json!({"kind":"dom"}), "arguments.kind"),
            (1, json!({"sessionId":"other"}), "arguments.sessionId"),
            (1, json!({"windowHandleHash":"other"}), "arguments.windowHandleHash"),
            (1, json!({"query":{"windowHandleHash":"other"}}), "arguments.query.windowHandleHash"),
            (1, json!({"kind":"point"}), "arguments.bounds"),
            (1, json!({"kind":"window-region","bounds":point}), "arguments.bounds.width"),
            (1, json!({"kind":"point","bounds":point,
                "guardBounds":{"left":2,"top":2,"width":5,"height":5}}), "arguments.bounds"),
        ] {
            for dry_run in [true, false] {
                let mut args = plan.clone();
                args["dryRun"] = json!(dry_run);
                args["recoveryPatches"] = json!([{"stepIndex":index,"arguments":patch}]);
                let result = runtime.run_tool("workflow.run", &args);
                assert_eq!(result["error"]["code"], "validation_failed", "{args}");
                assert_eq!(result["evidence"]["inputPath"], format!("$.steps[1].{field}"), "{args}");
                assert_eq!(result["evidence"]["stepsRun"], 0);
            }
        }
        assert!(runtime.state.read().unwrap().sessions.is_empty());
        assert!(!dir.path().exists());

        let mut args = plan;
        args["steps"][1]["arguments"] = json!({"kind":"point", "bounds":point, "query":{"windowHandleHash":"FIXTURE"}});
        args["dryRun"] = json!(true);
        let preview = runtime.run_tool("workflow.run", &args);
        assert_eq!(preview["data"]["sessionBindings"], json!({"1":0,"2":0}));
        assert!(preview["data"].get("targetIds").is_none());
        args["dryRun"] = json!(false);
        args["steps"][0]["arguments"]["windowHandleHash"] = json!("Direct");
        args["recoveryPatches"] = json!([{"stepIndex":1,"arguments":{"query":{"windowHandleHash":" direct "}}}]);
        let result = runtime.run_tool("workflow.run", &args);
        assert_eq!(result["ok"], true, "{result:?}");
        let id = result["data"]["targetIds"]["1"].as_str().unwrap();
        assert_eq!(runtime.get_target(id).unwrap()["windowHandleHash"], "Direct");
        assert!(result["evidence"]["stepReceipts"]["1"]["result"].get("data").is_none());
    }

    #[test]
    fn workflow_preflights_unbound_resolution_before_resources_and_idempotency() {
        let dir = TestWorkflowRuntimeDirectory::new("workflow-target-preflight");
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string());
        let runtime = Runtime::new(env);
        let mut plan = json!({"idempotencyKey":"point-preflight", "steps":[
            {"tool":"observe.start", "arguments":{"includeWindowSummary":false}},
            {"tool":"target.resolve", "arguments":{"kind":"point"}},
            {"tool":"observe.stop", "sessionFromStep":0}
        ]});
        let point = json!({"left":-5,"top":2,"width":0,"height":0});
        for (patch, field) in [
            (json!(null), "bounds"),
            (json!({"kind":"window-region"}), "bounds"),
            (json!({"kind":"window-region","bounds":point}), "bounds.width"),
            (json!({"sessionId":"external"}), "bounds"),
            (json!({"bounds":point,"guardBounds":{"left":0,"top":0,"width":8,"height":8}}), "bounds"),
            (json!({"kind":"uia","windowHandleHash":"a","query":{"windowHandleHash":"b"}}), "windowHandleHash"),
            (json!({"kind":"uia","query":{"name":"Save","index":0.5}}), "query.index"),
            (json!({"kind":"dom","sessionId":"external"}), "sessionId"),
        ] {
            for dry_run in [true, false] {
                let mut args = plan.clone();
                args["dryRun"] = json!(dry_run);
                if !patch.is_null() {
                    args["recoveryPatches"] = json!([{"stepIndex":1,"arguments":patch}]);
                }
                let result = runtime.run_tool("workflow.run", &args);
                assert_eq!(result["error"]["code"], "validation_failed", "{args}");
                let ev = &result["evidence"];
                assert_eq!(ev["inputPath"], format!("$.steps[1].arguments.{field}"), "{args}");
                assert_eq!(ev["failedStepIndex"], 1);
                assert_eq!(ev["stepsRun"], 0);
                assert_eq!(ev["dispatched"], false);
            }
        }
        // A preview validates literal scopes without requiring an existing session.
        let mut preview = plan.clone();
        preview["dryRun"] = json!(true);
        preview["steps"][1]["arguments"] = json!({"kind":"point","bounds":point,"sessionId":"external"});
        assert_eq!(runtime.run_tool("workflow.run", &preview)["ok"], true);
        {
            let state = runtime.state.read().unwrap();
            assert!(state.sessions.is_empty());
            assert!(state.in_flight_plans.is_empty());
            assert!(state.cached_plans.is_empty());
        }
        assert!(!dir.path().exists());
        plan["recoveryPatches"] = json!([{"stepIndex":1,"arguments":{"bounds":point}}]);
        let fixed = runtime.run_tool("workflow.run", &plan);
        assert_eq!(fixed["ok"], true, "{fixed:?}");
        assert_eq!(fixed["data"]["stepsRun"], 3);
        assert!(fixed["data"]["targetIds"]["1"].is_string());
        assert_eq!(runtime.run_tool("workflow.run", &plan)["data"]["replayed"], true);
    }

    #[test]
    fn workflow_target_binding_previews_without_resources_then_replays_without_resolving() {
        let dir = TestWorkflowRuntimeDirectory::new("workflow-target-binding");
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string());
        let runtime = Runtime::new(env);
        let mut args = json!({"dryRun":true,"idempotencyKey":"bound-target", "steps":[
            {"tool":"target.resolve","arguments":point_plan()["resolve"]},
            {"tool":"target.preview","targetFromStep":0}
        ]});
        let preview = runtime.run_tool("workflow.run", &args);
        assert_eq!(preview["ok"], true, "{preview:?}");
        assert_eq!(preview["data"]["targetBindings"], json!({"1":0}));
        assert!(runtime.state.read().unwrap().targets.is_empty());
        assert!(!dir.path().exists());
        args["expectedPlanId"] = preview["data"]["planId"].clone();
        args["dryRun"] = json!(false);
        let fresh = runtime.run_tool("workflow.run", &args);
        assert_eq!(fresh["ok"], true, "{fresh:?}");
        let id = fresh["data"]["targetIds"]["0"].as_str().unwrap();
        let receipts = &fresh["evidence"]["stepReceipts"];
        assert_eq!(receipts["0"]["targetBindingSatisfied"], true);
        assert_eq!(receipts["1"]["targetFromStep"], 0);
        assert_eq!(receipts["1"]["result"]["ok"], true);
        assert_eq!(receipts["1"]["result"]["evidence"]["cacheOnly"], true);
        assert!(receipts["1"]["result"].get("data").is_none());
        let stored = runtime.cached_target(id).unwrap().stored_at;
        args["replayOnly"] = json!(true);
        let replay = runtime.run_tool("workflow.run", &args);
        assert_eq!(replay["ok"], true, "{replay:?}");
        assert_eq!(replay["evidence"]["replayed"], true);
        assert_eq!(replay["evidence"]["stepsRun"], 0);
        assert_eq!(runtime.cached_target(id).unwrap().stored_at, stored);
        assert_eq!(runtime.state.read().unwrap().targets.len(), 1);
        assert_eq!(std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap().lines().count(), 1);
    }

    #[test]
    fn workflow_interact_target_binding_previews_and_preflights_without_resolving() {
        let dir = TestWorkflowRuntimeDirectory::new("workflow-interact-target-binding");
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string());
        let runtime = Runtime::new(env);
        let args = json!({"dryRun":true,"steps":[
            {"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":"fixture"}},
            {"tool":"target.read","targetFromStep":0},
            {"tool":"action.interact","targetFromStep":0,"arguments":{"action":"click","executionMode":"semantic"}},
            {"tool":"target.read","targetFromStep":0}
        ]});
        let preview = runtime.run_tool("workflow.run", &args);
        assert_eq!(preview["ok"], true, "{preview:?}");
        assert_eq!(preview["data"]["targetBindings"], json!({"1":0,"2":0,"3":0}));
        for patch in [json!({"action":"not-an-action"}),json!({"timeoutMs":49}),json!({"targetId":"other"}),json!({"windowHandleHash":"other"})] {
            for dry_run in [false, true] {
                let mut invalid = args.clone();
                invalid["dryRun"] = json!(dry_run);
                invalid["recoveryPatches"] = json!([{"stepIndex":2,"arguments":patch}]);
                let result = runtime.run_tool("workflow.run", &invalid);
                assert_eq!(result["error"]["code"], "validation_failed", "{result:?}");
                assert_eq!(result["evidence"]["stepsRun"], 0);
                assert_eq!(result["evidence"]["dispatched"], false);
            }
        }
        assert!(runtime.state.read().unwrap().targets.is_empty());
        assert!(!dir.path().exists());
    }

    #[test]
    fn workflow_form_bindings_preflight_all_steps_without_resolving() {
        let dir = TestWorkflowRuntimeDirectory::new("workflow-form-binding");
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into());
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string());
        let disabled = Runtime::new(env.clone());
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS".into(), "1".into());
        let runtime = Runtime::new(env);
        for tool in ["action.setValue", "action.select"] {
            for source in [
                json!({"kind":"uia","windowHandleHash":"fixture"}),
                json!({"kind":"dom","query":{"selector":"#entry"}}),
            ] {
                let args = json!({"dryRun":true,"steps":[
                    {"tool":"target.resolve","arguments":source},
                    {"tool":"target.read","targetFromStep":0},
                    {"tool":tool,"targetFromStep":0,"arguments":{"value":""}},
                    {"tool":"target.read","targetFromStep":0}
                ]});
                let preview = runtime.run_tool("workflow.run", &args);
                assert_eq!(preview["ok"], true, "{preview:?}");
                assert_eq!(preview["data"]["targetBindings"], json!({"1":0,"2":0,"3":0}));
                for dry_run in [false, true] {
                    let mut invalid = args.clone();
                    invalid["dryRun"] = json!(dry_run);
                    let result = disabled.run_tool("workflow.run", &invalid);
                    assert_eq!(result["error"]["code"], "capability_disabled", "{result:?}");
                    assert_eq!(result["evidence"]["failedStepIndex"], 2);
                    assert_eq!(result["evidence"]["stepsRun"], 0);
                    assert_eq!(result["evidence"]["dispatched"], false);
                    for patch in [
                        json!({"value":null}), json!({"value":7}), json!({"value":false}),
                        json!({"timeoutMs":49}), json!({"timeoutMs":5001}),
                        json!({"targetId":"other"}), json!({"windowHandleHash":"other"}),
                    ] {
                        invalid["recoveryPatches"] = json!([{"stepIndex":2,"arguments":patch}]);
                        let result = runtime.run_tool("workflow.run", &invalid);
                        assert_eq!(result["error"]["code"], "validation_failed", "{result:?}");
                        assert_eq!(result["evidence"]["stepsRun"], 0);
                        assert_eq!(result["evidence"]["dispatched"], false);
                    }
                }
                let mut missing = args;
                missing["steps"][2]["arguments"] = json!({});
                let result = runtime.run_tool("workflow.run", &missing);
                assert_eq!(result["error"]["code"], "validation_failed");
                assert_eq!(result["evidence"]["stepsRun"], 0);
            }
        }
        for tested in [&runtime, &disabled] {
            let state = tested.state.read().unwrap();
            assert!(state.targets.is_empty());
            assert!(state.sessions.is_empty());
            assert!(state.in_flight_plans.is_empty());
            assert!(state.cached_plans.is_empty());
        }
        assert!(!dir.path().exists());
    }

    #[test]
    fn workflow_target_binding_requires_a_nonempty_source_id_and_updates_only_consumers() {
        let consumer = |source| WorkflowStep {
            tool:"target.preview".into(), arguments:JsonObject::new(), session_from_step:None,
            window_from_step:None, target_from_step:Some(source), always_run:false,
        };
        let mut pending = [consumer(0),consumer(1),consumer(0),consumer(0),consumer(0),consumer(0)];
        pending[2].tool = "action.interact".into();
        pending[2].arguments.insert("action".into(), json!("click"));
        pending[3].tool = "action.setValue".into();
        pending[3].arguments.insert("value".into(), json!(""));
        pending[4].tool = "action.select".into();
        pending[4].arguments.insert("value".into(), json!("choice"));
        pending[5].tool = "target.list".into();
        pending[5].arguments.insert("limit".into(), json!(1));
        assert_eq!(bind_workflow_targets(2, &json!({}), &mut pending), None);
        for data in [json!({}),json!({"targetId":null}),json!({"targetId":" "}),json!({"targetId":42})] {
            assert_eq!(bind_workflow_targets(0, &data, &mut pending), Some(false));
            assert!(pending.iter().all(|step| !step.arguments.contains_key("targetId")
                && !step.arguments.contains_key("rootTargetId")));
        }
        assert_eq!(bind_workflow_targets(0, &json!({"targetId":"current","values":[{"text":"not-shared"}]}), &mut pending), Some(true));
        assert_eq!(pending[0].arguments, json!({"targetId":"current"}).as_object().unwrap().clone());
        assert!(pending[1].arguments.is_empty());
        assert_eq!(pending[2].arguments, json!({"targetId":"current","action":"click"}).as_object().unwrap().clone());
        assert_eq!(pending[3].arguments, json!({"targetId":"current","value":""}).as_object().unwrap().clone());
        assert_eq!(pending[4].arguments, json!({"targetId":"current","value":"choice"}).as_object().unwrap().clone());
        assert_eq!(pending[5].arguments, json!({"rootTargetId":"current","limit":1}).as_object().unwrap().clone());
    }

    #[test]
    fn workflow_container_list_previews_root_binding_without_resolving() {
        let dir = TestWorkflowRuntimeDirectory::new("workflow-container-preview");
        let runtime = Runtime::new(crate::RuntimeEnv::from([
            ("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into()),
            ("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string()),
        ]));
        let args = json!({"dryRun":true,"steps":[
            {"tool":"target.resolve","arguments":{"kind":"uia",
                "query":{"windowHandleHash":"fixture","automationId":"Panel"}}},
            {"tool":"target.list","targetFromStep":0,
                "arguments":{"controlType":"Button","offset":1,"limit":1}}
        ]});
        let preview = runtime.run_tool("workflow.run", &args);
        assert_eq!(preview["ok"], true, "{preview:?}");
        assert_eq!(preview["data"]["targetBindings"], json!({"1":0}));
        assert_eq!(preview["evidence"]["stepsRun"], 0);
        for (patch, field) in [
            (json!({"rootTargetId":"other"}), "rootTargetId"),
            (json!({"targetId":"other"}), "targetId"),
            (json!({"windowHandleHash":"other"}), "windowHandleHash"),
            (json!({"limit":51}), "limit"),
            (json!({"isSelected":null}), "isSelected"),
        ] {
            for dry in [true, false] {
                let mut invalid = args.clone();
                invalid["dryRun"] = json!(dry);
                invalid["recoveryPatches"] = json!([{"stepIndex":1,"arguments":patch}]);
                let result = runtime.run_tool("workflow.run", &invalid);
                assert_eq!(result["error"]["code"], "validation_failed", "{result:?}");
                assert_eq!(result["evidence"]["inputPath"], format!("$.steps[1].arguments.{field}"));
                assert_eq!(result["evidence"]["stepsRun"], 0);
            }
        }
        let state = runtime.state.read().unwrap();
        assert!(state.targets.is_empty());
        assert!(state.sessions.is_empty());
        assert!(state.cached_plans.is_empty());
        assert!(!dir.path().exists());
    }

    #[test]
    fn workflow_container_list_binds_at_source_before_any_later_step() {
        for source_id in [json!("resolved-root"), Value::Null, json!(" "), json!(42)] {
            let dir = TestWorkflowRuntimeDirectory::new("workflow-container-execution");
            let runtime = Runtime::new(crate::RuntimeEnv::from([
                ("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string()),
            ]));
            let workflow = crate::catalog::tool_by_name("workflow.run").unwrap();
            let args = json!({"steps":[
                {"tool":"target.resolve","arguments":{"kind":"uia",
                    "windowHandleHash":"fixture","query":{"automationId":"Panel"}}},
                {"tool":"health"},
                {"tool":"target.list","targetFromStep":0,"arguments":{"limit":1}},
                {"tool":"action.interact","targetFromStep":0,"arguments":{"action":"click"}}
            ]});
            let plan = build_workflow_plan_checked(args.as_object().unwrap()).unwrap();
            let mut calls = Vec::new();
            let result = runtime.execute_workflow_plan_with(&workflow, crate::result::now_ms(),
                &plan.current_plan_id, plan.steps.clone(), "", "", |name, args| {
                    calls.push(name.to_owned());
                    let definition = crate::catalog::tool_by_name(name).unwrap();
                    let data = match name {
                        "target.resolve" => json!({"targetId":source_id}),
                        "target.list" => {
                            assert_eq!(args["rootTargetId"], "resolved-root");
                            assert!(args.get("targetId").is_none());
                            assert!(args.get("windowHandleHash").is_none());
                            json!({"rootTargetId":args["rootTargetId"],"controls":[],"count":0})
                        },
                        "action.interact" => {
                            assert_eq!(args["targetId"], "resolved-root");
                            assert!(args.get("rootTargetId").is_none());
                            json!({})
                        },
                        "health" => json!({}),
                        _ => panic!("unexpected tool {name}"),
                    };
                    success(&definition, 0, data.as_object().unwrap().clone(),
                        json!({"dispatched":false}).as_object().unwrap().clone())
                });
            let valid = source_id == "resolved-root";
            assert_eq!(result["ok"], valid, "{result:?}");
            assert_eq!(result["evidence"]["stepReceipts"]["0"]["targetBindingSatisfied"], valid);
            if valid {
                assert_eq!(calls, ["target.resolve","health","target.list","action.interact"]);
                assert_eq!(result["data"]["controlLists"]["2"]["rootTargetId"], "resolved-root");
                assert_eq!(result["evidence"]["stepReceipts"]["2"]["targetFromStep"], 0);
            } else {
                assert_eq!(calls, ["target.resolve"]);
                assert_eq!(result["evidence"]["failedStepIndex"], 0);
                assert!(result.get("data").is_none());
            }
        }
    }

    #[test]
    fn workflow_window_binding_requires_the_unique_hash_and_updates_only_its_consumers() {
        let consumer = |tool: &str, source| WorkflowStep {
            tool: tool.into(), arguments: JsonObject::new(),
            session_from_step: None, window_from_step: Some(source), target_from_step: None, always_run: false,
        };
        let mut pending = [
            consumer("observe.start", 0), consumer("screenshot.capture", 1), consumer("screenshot.capture", 0),
            consumer("observe.waitFor", 0), consumer("observe.waitFor", 1),
            consumer("target.resolve", 0), consumer("target.resolve", 1),
            consumer("window.setBounds", 0), consumer("window.setBounds", 1),
            consumer("target.list", 0), consumer("target.list", 1),
        ];
        let page = json!({"windows":[{"windowHandleHash":"first"}],"truncated":true});
        assert_eq!(bind_observation_windows(2, "window.list", &page, &mut pending), None);
        assert_eq!(bind_observation_windows(0, "window.list", &page, &mut pending), Some(false));
        assert!(pending.iter().all(|s| s.arguments.is_empty()));
        let unique = json!({"windowHandleHash":"selected"});
        assert_eq!(bind_observation_windows(0, "window.list", &unique, &mut pending), Some(true));
        assert_eq!(pending[0].arguments["windowHandleHash"], "selected");
        assert!(pending[1].arguments.is_empty());
        assert_eq!(pending[2].arguments["windowHandleHash"], "selected");
        assert_eq!(pending[3].arguments["windowHandleHash"], "selected");
        assert_eq!(pending[5].arguments["windowHandleHash"], "selected");
        assert_eq!(pending[7].arguments["windowHandleHash"], "selected");
        assert!(pending[8].arguments.is_empty());
        assert_eq!(pending[9].arguments["windowHandleHash"], "selected");
        assert!(pending[10].arguments.is_empty());

        let wait = json!({"condition":"window_present", "windowHandleHash":"echo", "searchComplete":true,
            "windowMatchCount":1, "window":{"windowHandleHash":"matched"}});
        for (field, value) in [
            ("condition", json!("window_absent")), ("searchComplete", json!(false)),
            ("windowMatchCount", json!(2)), ("windowMatchCount", Value::Null),
            ("window", json!({})), ("window", json!({"windowHandleHash":" "})),
        ] {
            let mut ambiguous = wait.clone();
            ambiguous[field] = value;
            assert_eq!(bind_observation_windows(1, "observe.waitFor", &ambiguous, &mut pending), Some(false));
            assert!(pending[1].arguments.is_empty());
            assert!(pending[4].arguments.is_empty());
            assert!(pending[6].arguments.is_empty());
            assert!(pending[8].arguments.is_empty());
            assert!(pending[10].arguments.is_empty());
        }
        assert_eq!(bind_observation_windows(1, "observe.waitFor", &wait, &mut pending), Some(true));
        assert_eq!(pending[1].arguments["windowHandleHash"], "matched");
        assert_eq!(pending[4].arguments["windowHandleHash"], "matched");
        assert_eq!(pending[6].arguments["windowHandleHash"], "matched");
        assert_eq!(pending[8].arguments["windowHandleHash"], "matched");
        assert_eq!(pending[10].arguments["windowHandleHash"], "matched");
        assert_eq!(pending[0].arguments["windowHandleHash"], "selected");
    }

    #[test]
    fn workflow_window_wait_checks_the_effective_source_before_any_step_runs() {
        let dir = TestWorkflowRuntimeDirectory::new("workflow-window-wait");
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string());
        let runtime = Runtime::new(env);
        let mut plan = json!({"steps":[
            {"tool":"observe.start","arguments":{"includeWindowSummary":false}},
            {"tool":"observe.waitFor","arguments":{"condition":"window_present","query":{"className":"Dialog"}}},
            {"tool":"observe.start","windowFromStep":1}
        ]});
        for (patch, path) in [
            (json!({"condition":"window_absent"}), "$.steps[2].windowFromStep"),
            (json!({"condition":"uia_present"}), "$.steps[2].windowFromStep"),
            (json!({"query":{}}), "$.steps[1].arguments.query"),
            (json!({"sessionId":"session"}), "$.steps[1].arguments.sessionId"),
            (json!({"windowHandleHash":"a", "query":{"windowHandleHash":"b"}}), "$.steps[1].arguments.windowHandleHash"),
        ] {
            plan["recoveryPatches"] = json!([{"stepIndex":1,"arguments":patch}]);
            let result = runtime.run_tool("workflow.run", &plan);
            assert_eq!(result["error"]["code"], "validation_failed", "{result:?}");
            assert_eq!(result["evidence"]["inputPath"], path, "{result:?}");
            assert_eq!(result["evidence"]["stepsRun"], 0);
        }
        assert!(!dir.path().exists());
    }

    #[test]
    fn workflow_window_scope_preflights_patched_filters_and_dynamic_consumers() {
        let dir = TestWorkflowRuntimeDirectory::new("workflow-window-binding");
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string());
        let runtime = Runtime::new(env);
        let mut plan = json!({"dryRun":true,"steps":[
            {"tool":"window.list","arguments":{"titleContains":"Fixture"}},
            {"tool":"observe.start","windowFromStep":0,"arguments":{"includeUiaEvents":true}},
            {"tool":"observe.snapshot","sessionFromStep":1,"arguments":{"includeFrameDiff":true}},
            {"tool":"target.resolve","sessionFromStep":1,"arguments":{"kind":"uia"}},
            {"tool":"observe.waitFor","sessionFromStep":1,"arguments":{"condition":"uia_present"}}
        ]});
        let preview = runtime.run_tool("workflow.run", &plan);
        assert_eq!(preview["ok"], true, "{preview:?}");
        plan["dryRun"] = json!(false);
        for (idx, patch, path) in [
            (0, json!({"titleContains":"  "}), "$.steps[0].arguments.titleContains"),
            (0, json!({"processName":"  "}), "$.steps[0].arguments.processName"),
            (1, json!({"hints":{"windowHandleHash":"other"}}), "$.steps[1].arguments.hints.windowHandleHash"),
            (1, json!({"includeUiaEvents":false}), "$.steps[4].sessionFromStep"),
            (2, json!({"windowHandleHash":"other"}), "$.steps[2].arguments.windowHandleHash"),
            (3, json!({"query":{"windowHandleHash":"window_pending"}}), "$.steps[3].arguments.query.windowHandleHash"),
            (3, json!({"kind":"dom"}), "$.steps[3].arguments.kind"),
            (3, json!({"kind":"point"}), "$.steps[3].arguments.bounds"),
            (4, json!({"intervalMs":200,"eventFallbackMs":100}), "$.steps[4].arguments.eventFallbackMs"),
        ] {
            plan["recoveryPatches"] = json!([{"stepIndex":idx,"arguments":patch}]);
            let result = runtime.run_tool("workflow.run", &plan);
            assert_eq!(result["error"]["code"], "validation_failed", "{result:?}");
            assert_eq!(result["evidence"]["inputPath"], path, "{result:?}");
            assert_eq!(result["evidence"]["stepsRun"], 0);
        }
        assert!(!dir.path().exists());
    }

    #[test]
    fn workflow_target_list_preflights_patched_filters_without_enumerating() {
        let dir = TestWorkflowRuntimeDirectory::new("workflow-list-binding");
        let runtime = Runtime::new(crate::RuntimeEnv::from([
            ("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into()),
            ("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string()),
        ]));
        let scoped = json!({"dryRun":true,"steps":[{"tool":"target.list",
            "arguments":{"rootTargetId":"container","limit":1}}]});
        let preview = runtime.run_tool("workflow.run", &scoped);
        assert_eq!(preview["ok"], true, "{preview:?}");
        assert_eq!(preview["evidence"]["stepsRun"], 0);
        for dry in [true, false] {
            let mut conflicting = scoped.clone();
            conflicting["dryRun"] = json!(dry);
            conflicting["recoveryPatches"] = json!([{"stepIndex":0,
                "arguments":{"windowHandleHash":"other"}}]);
            let result = runtime.run_tool("workflow.run", &conflicting);
            assert_eq!(result["error"]["code"], "validation_failed", "{result:?}");
            assert_eq!(result["evidence"]["stepsRun"], 0);
        }
        for source in [
            json!({"tool":"window.list","arguments":{"processId":42}}),
            json!({"tool":"observe.waitFor","arguments":{"condition":"window_present","query":{"processId":42}}}),
        ] {
            let mut args = json!({"dryRun":true,"steps":[source,
                {"tool":"target.list","windowFromStep":0,"arguments":{"controlType":"ListItem","isSelected":true,"offset":10,"limit":5}}]});
            let preview = runtime.run_tool("workflow.run", &args);
            assert_eq!(preview["ok"], true, "{preview:?}");
            assert_eq!(preview["data"]["windowBindings"], json!({"1":0}));
            for (patch, field) in [
                (json!({"isSelected":null}), "isSelected"),
                (json!({"offset":-1}), "offset"),
                (json!({"limit":51}), "limit"),
                (json!({"timeoutMs":49}), "timeoutMs"),
                (json!({"nameExact":" "}), "nameExact"),
                (json!({"rootTargetId":"container"}), "rootTargetId"),
                (json!({"windowHandleHash":"other"}), "windowHandleHash"),
            ] {
                for dry in [true,false] {
                    args["dryRun"] = json!(dry);
                    args["recoveryPatches"] = json!([{"stepIndex":1,"arguments":patch}]);
                    let result = runtime.run_tool("workflow.run", &args);
                    assert_eq!(result["error"]["code"], "validation_failed", "{result:?}");
                    assert_eq!(result["evidence"]["inputPath"], format!("$.steps[1].arguments.{field}"));
                    assert_eq!(result["evidence"]["stepsRun"], 0);
                }
            }
        }
        let state = runtime.state.read().unwrap();
        assert!(state.targets.is_empty());
        assert!(state.sessions.is_empty());
        assert!(state.cached_plans.is_empty());
        assert!(!dir.path().exists());
    }

    #[test]
    fn workflow_native_wait_binds_only_the_requested_start_receipt() {
        let mut step = WorkflowStep {
            tool: "observe.waitFor".to_string(), arguments: JsonObject::new(), session_from_step: Some(1),
            window_from_step: None, target_from_step: None, always_run: false,
        };
        let mut ids = JsonObject::new();
        assert_eq!(bind_observation_session(&mut step, &ids), Err(1));
        for missing in [Value::Null, json!("  "), json!(1)] {
            ids.insert("observationSessionIds".into(), json!({"0":"other", "1":missing}));
            assert_eq!(bind_observation_session(&mut step, &ids), Err(1));
            assert!(!step.arguments.contains_key("sessionId"));
        }
        ids.insert("observationSessionIds".into(), json!({"0":"other", "1":"selected"}));
        bind_observation_session(&mut step, &ids).unwrap();
        assert_eq!(step.arguments["sessionId"], "selected");
    }

    #[test]
    fn workflow_native_wait_validates_the_patched_subscription_before_running() {
        let dir = TestWorkflowRuntimeDirectory::new("workflow-native-wait");
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string());
        let runtime = Runtime::new(env);
        let plan = json!({"dryRun":true,"steps":[
            {"tool":"observe.start", "arguments":{"includeUiaEvents":true,"includeWindowSummary":false,
                "hints":{"windowHandleHash":" Fixture "}}},
            {"tool":"observe.waitFor", "sessionFromStep":0, "arguments":{"condition":"uia_present"}},
            {"tool":"observe.stop", "sessionFromStep":0}
        ]});
        for arguments in [
            json!({"condition":"uia_present", "windowHandleHash":"FIXTURE", "query":{"name":"Save"}}),
            json!({"condition":"uia_absent", "query":{"windowHandleHash":" fixture "},
                   "intervalMs":200.0, "eventFallbackMs":200.0}),
            json!({"condition":"uia_toggle_state", "expectedToggleState":"off", "query":{"automationId":"box"}}),
            json!({"condition":"uia_expansion_state", "expectedExpansionState":"expanded", "query":{"automationId":"tree"}}),
            json!({"condition":"uia_range_value", "minimumRangeValue":80, "maximumRangeValue":100, "query":{"automationId":"progress"}}),
            json!({"condition":"uia_value_equals", "expectedValue":"", "query":{"automationId":"entry"}}),
            json!({"condition":"uia_enabled", "query":{"automationId":"save"}}),
            json!({"condition":"uia_disabled", "query":{"nameExact":"Save"}}),
            json!({"condition":"uia_onscreen", "query":{"nameExact":"Save"}}),
            json!({"condition":"uia_offscreen", "query":{"automationId":"save"}}),
            json!({"condition":"uia_selected", "query":{"automationId":"tab"}}),
            json!({"condition":"uia_unselected", "query":{"nameExact":"Tab"}}),
        ] {
            let mut preview = plan.clone();
            preview["steps"][1]["arguments"] = arguments;
            let result = runtime.run_tool("workflow.run", &preview);
            assert_eq!(result["ok"], true, "{result:?}");
            assert_eq!(result["data"]["sessionBindings"], json!({"1":0,"2":0}));
        }
        for (index, patch, field) in [
            (0, json!({"includeUiaEvents":false}), "sessionFromStep"),
            (1, json!({"condition":"window_present","query":{"titleContains":"Fixture"}}), "arguments.condition"),
            (1, json!({"condition":"uia_toggle_state"}), "arguments.expectedToggleState"),
            (1, json!({"condition":"uia_expansion_state","query":{"automationId":"tree"}}), "arguments.expectedExpansionState"),
            (1, json!({"condition":"uia_expansion_state","expectedExpansionState":"expanded","query":{"index":0}}), "arguments.query"),
            (1, json!({"condition":"uia_range_value","minimumRangeValue":80,"maximumRangeValue":79,"query":{"automationId":"progress"}}), "arguments.maximumRangeValue"),
            (1, json!({"condition":"uia_value_equals","query":{"automationId":"entry"}}), "arguments.expectedValue"),
            (1, json!({"condition":"uia_value_equals","expectedValue":42,"query":{"automationId":"entry"}}), "arguments.expectedValue"),
            (1, json!({"condition":"uia_present","expectedValue":""}), "arguments.expectedValue"),
            (1, json!({"condition":"uia_enabled", "query":{"index":1}}), "arguments.query"),
            (1, json!({"condition":"uia_disabled", "query":{"nameExact":"Save", "windowHandleHash":"other"}}), "arguments.query.windowHandleHash"),
            (1, json!({"windowHandleHash":" "}), "arguments.windowHandleHash"),
            (1, json!({"windowHandleHash":"other"}), "arguments.windowHandleHash"),
            (1, json!({"windowHandleHash":"fixture", "query":{"windowHandleHash":"other"}}), "arguments.query.windowHandleHash"),
            (1, json!({"eventFallbackMs":199}), "arguments.eventFallbackMs"),
            (1, json!({"intervalMs":850.0, "eventFallbackMs":849.0}), "arguments.eventFallbackMs"),
            (1, json!({"sessionId":"other"}), "arguments.sessionId"),
        ] {
            for dry_run in [true, false] {
                let mut args = plan.clone();
                args["dryRun"] = json!(dry_run);
                args["recoveryPatches"] = json!([{"stepIndex":index,"arguments":patch}]);
                let result = runtime.run_tool("workflow.run", &args);
                assert_eq!(result["error"]["code"], "validation_failed", "{args}");
                assert_eq!(result["evidence"]["inputPath"], format!("$.steps[1].{field}"));
                assert_eq!(result["evidence"]["stepsRun"], 0);
                assert_eq!(result["evidence"]["dispatched"], false);
            }
        }
        assert!(runtime.state.read().unwrap().sessions.is_empty());
        assert!(!dir.path().exists());
    }

    #[test]
    fn workflow_observation_preflight_checks_patched_reads_before_creating_sessions() {
        let dir = TestWorkflowRuntimeDirectory::new("workflow-observation-preflight");
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string());
        let runtime = Runtime::new(env);
        let start = json!({"tool":"observe.start", "arguments":{"includeWindowSummary":false}});
        let snapshot = json!({"tool":"observe.snapshot", "sessionFromStep":0});
        let events = json!({"tool":"observe.events", "sessionFromStep":0});
        let stop = json!({"tool":"observe.stop"});
        for (step, patch, field) in [
            (&stop, json!({"sessionId":"  "}), "sessionId"),
            (&json!({"tool":"window.list", "arguments":{"titleContains":"A"}}),
                json!({"titleExact":"A"}), "titleExact"),
            (&json!({"tool":"observe.waitFor", "arguments":{"condition":"window_present"}}),
                json!({"query":{"titleExact":"A","titleContains":"A"}}), "query.titleExact"),
            (&json!({"tool":"observe.waitFor", "arguments":{"condition":"window_absent"}}),
                json!({"query":{"titleExact":"A","titleContains":"A"}}), "query.titleExact"),
            (&snapshot, json!({"refresh":true,"cachedOnly":true}), "cachedOnly"),
            (&events, json!({"refresh":true,"cachedOnly":true}), "cachedOnly"),
            (&snapshot, json!({"cachedOnly":true,"includeFrameDiff":true}), "cachedOnly"),
            (&snapshot, json!({"minimizedStrategy":"background_wake"}), "minimizedStrategy"),
            (&snapshot, json!({"includeFrameDiff":true}), "windowHandleHash"),
            (&start, json!({"includeUiaEvents":true,"hints":{}}), "windowHandleHash"),
        ] {
            for preview in [true, false] {
                let args = json!({
                    "steps":[start, step], "idempotencyKey":"preflight-reads", "dryRun":preview,
                    "recoveryPatches":[{"stepIndex":1,"arguments":patch}]
                });
                let rejected = runtime.run_tool("workflow.run", &args);
                assert_eq!(rejected["error"]["code"], "validation_failed", "{args}");
                let ev = &rejected["evidence"];
                assert_eq!(ev["inputPath"], format!("$.steps[1].arguments.{field}"));
                assert_eq!(ev["failedStepIndex"], 1);
                assert_eq!(ev["stepsRun"], 0);
                assert_eq!(ev["dispatched"], false);
            }
        }
        for hint in [json!({"windowHandleHash":"fixture"}), json!({"hints":{"windowHandleHash":"fixture"}})] {
            let mut plan = json!({
                "dryRun":true, "steps":[start, snapshot],
                "recoveryPatches":[{"stepIndex":0,"arguments":hint}]
            });
            plan["steps"][0]["arguments"]["includeUiaEvents"] = json!(true);
            plan["steps"][1]["arguments"] = json!({"includeFrameDiff":true,"minimizedStrategy":"background_wake"});
            assert_eq!(runtime.run_tool("workflow.run", &plan)["ok"], true, "{plan}");
        }
        for read in [
            json!({"tool":"observe.snapshot", "sessionFromStep":0,
                   "arguments":{"includeFrameDiff":true,"windowHandleHash":"fixture"}}),
            json!({"tool":"observe.snapshot", "arguments":{"includeFrameDiff":true,"sessionId":"external"}}),
        ] {
            let plan = json!({"dryRun":true, "steps":[start, read]});
            assert_eq!(runtime.run_tool("workflow.run", &plan)["ok"], true, "{plan}");
        }
        let state = runtime.state.read().unwrap();
        assert!(state.sessions.is_empty());
        assert!(state.in_flight_plans.is_empty());
        assert!(state.cached_plans.is_empty());
        assert!(!dir.path().exists());
    }

    #[test]
    fn workflow_always_run_preview_and_replay_describe_the_normal_stop() {
        let dir = TestWorkflowRuntimeDirectory::new("workflow-always-run");
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string());
        let runtime = Runtime::new(env);
        let mut args = json!({"dryRun":true, "idempotencyKey":"normal-stop", "steps":[
            {"tool":"observe.start", "arguments":{"includeWindowSummary":false}},
            {"tool":"observe.stop", "sessionFromStep":0}
        ]});
        let original = runtime.run_tool("workflow.run", &args);
        assert!(original["data"].get("alwaysRunStops").is_none());
        args["steps"][1]["alwaysRun"] = json!(true);
        let preview = runtime.run_tool("workflow.run", &args);
        assert_eq!(preview["data"]["alwaysRunStops"], json!({"1":0}));
        assert_eq!(preview["data"]["sessionBindings"], json!({"1":0}));
        args["dryRun"] = json!(false);
        args["expectedPlanId"] = original["data"]["planId"].clone();
        let changed = runtime.run_tool("workflow.run", &args);
        assert_eq!(changed["error"]["code"], "validation_failed");
        assert_eq!(changed["evidence"]["stepsRun"], 0);
        assert!(!dir.path().exists());
        args["expectedPlanId"] = preview["data"]["planId"].clone();
        let first = runtime.run_tool("workflow.run", &args);
        let stops = json!({"1":{"sessionFromStep":0,"afterFailure":false,"ok":true,"releasedBuffers":true}});
        assert_eq!(first["data"]["observationStops"], stops);
        assert_eq!(first["data"]["stepsRun"], 2);
        assert!(runtime.state.read().unwrap().sessions.is_empty());
        args["replayOnly"] = json!(true);
        let replay = runtime.run_tool("workflow.run", &args);
        assert_eq!(replay["evidence"]["stepsRun"], 0);
        assert_eq!(replay["data"]["observationStops"], stops);
        assert_eq!(replay["data"]["observationSessionIds"], first["data"]["observationSessionIds"]);
    }

    #[test]
    fn workflow_failure_stops_continue_after_removal_error_and_skip_cleanup_leases() {
        let mut resources = json!({
            "observationSessionIds":{"0":"first", "1":"second"}, "observationCleanupSessionId":"lease"
        }).as_object().unwrap().clone();
        let mut receipts = JsonObject::new();
        let pending = [0, 2, 1].into_iter().map(|source| WorkflowStep {
            tool: "observe.stop".into(), arguments: JsonObject::new(),
            session_from_step: Some(source), window_from_step: None, target_from_step: None, always_run: true,
        });
        let mut stopped = Vec::new();
        run_failure_stops(3, pending, &mut resources, &mut receipts, |args| {
            stopped.push(args["sessionId"].clone());
            let result = if stopped.len() == 1 {
                json!({"ok":false,"error":{"code":"provider_unavailable","message":"private"},
                    "evidence":{"releasedBuffers":false,"nativeHandlerRemovalAcknowledged":false}})
            } else {
                json!({"ok":true,"data":{"stopped":true},"evidence":{"releasedBuffers":true,
                    "nativeHandlerRemovalAcknowledged":true,"nativeUiaEvents":{"status":"private"}}})
            };
            result.as_object().unwrap().clone()
        });
        assert_eq!(stopped, [json!("first"), json!("second")]);
        assert_eq!(resources["observationStops"], json!({
            "3":{"sessionFromStep":0,"afterFailure":true,"ok":false,"releasedBuffers":false,
                "nativeHandlerRemovalAcknowledged":false,"errorCode":"provider_unavailable"},
            "5":{"sessionFromStep":1,"afterFailure":true,"ok":true,"releasedBuffers":true,
                "nativeHandlerRemovalAcknowledged":true}
        }));
        assert_eq!(receipts.len(), 2);
        assert_eq!(receipts["3"]["result"]["ok"], false);
        assert!(receipts["5"]["result"].get("data").is_none());
    }

    #[test]
    fn workflow_keeps_existing_session_cursors_after_eviction_and_on_empty_pages() {
        let dir = TestWorkflowRuntimeDirectory::new("workflow-session-cursors");
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string());
        let runtime = Runtime::new(env);
        let start = runtime.run_tool("observe.start", &json!({"includeWindowSummary":false}));
        let id = start["data"]["sessionId"].as_str().unwrap();
        let capacity = crate::runtime::ObservationSession::MAX_EVENTS;
        {
            // Evict only the initial session_started event.
            let mut state = runtime.state.write().unwrap();
            let session = state.sessions.get_mut(id).unwrap();
            for _ in 0..capacity {
                session.push_event(json!({"type":"synthetic"}).as_object().unwrap().clone());
            }
        }
        let total = capacity + 1;
        let result = runtime.run_tool("workflow.run", &json!({"steps":[
            {"tool":"observe.snapshot", "arguments":{"sessionId":id, "cachedOnly":true}},
            {"tool":"observe.events", "arguments":{"sessionId":id, "cachedOnly":true, "cursor":0, "limit":1}},
            {"tool":"observe.events", "arguments":{"sessionId":id, "cachedOnly":true, "cursor":total}},
            {"tool":"observe.stop", "arguments":{"sessionId":id}}
        ]}));
        assert_eq!(result["ok"], true, "{result:?}");
        let summary = summarize_evidence(result.get("evidence"));
        for receipts in [&result["evidence"]["stepReceipts"], &summary["stepReceipts"]] {
            assert_eq!(receipts["0"]["eventCursor"], total);
            for (index, next, missed) in [("1", 2, 1), ("2", total, 0)] {
                let page = &receipts[index];
                assert_eq!(page["nextCursor"], next);
                assert_eq!(page["totalEvents"], total);
                assert_eq!(page["missedEvents"], missed);
                assert!(page.get("sessionFromStep").is_none());
                assert!(page["result"].get("data").is_none());
            }
            assert!(receipts["3"].get("nextCursor").is_none());
        }
    }

    #[test]
    fn workflow_binds_only_the_selected_sessions_and_keeps_cleanup_ids_on_failure() {
        let dir = TestWorkflowRuntimeDirectory::new("workflow-bound-sessions");
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string());
        let runtime = Runtime::new(env);
        let start = json!({"tool":"observe.start", "arguments":{"includeWindowSummary":false}});
        let mut args = json!({
            "idempotencyKey":"selected-sessions",
            "steps":[start, start,
                {"tool":"observe.stop", "sessionFromStep":1},
                {"tool":"observe.events", "sessionFromStep":0, "arguments":{"cachedOnly":true}},
                {"tool":"observe.snapshot", "arguments":{"sessionId":"missing", "cachedOnly":true}},
                {"tool":"observe.stop", "sessionFromStep":0}
            ]
        });
        for (patch, path) in [
            (json!({"stepIndex":1,"arguments":{"requestKey":"existing"}}), "$.steps[2].sessionFromStep"),
            (json!({"stepIndex":2,"arguments":{"sessionId":"other"}}), "$.steps[2].arguments.sessionId"),
            (json!({"stepIndex":3,"arguments":{"limit":0}}), "$.steps[3].arguments.limit"),
        ] {
            args["recoveryPatches"] = json!([patch]);
            let rejected = runtime.run_tool("workflow.run", &args);
            assert_eq!(rejected["error"]["code"], "validation_failed");
            assert_eq!(rejected["evidence"]["stepsRun"], 0);
            assert_eq!(rejected["evidence"]["inputPath"], path);
        }
        args["recoveryPatches"] = json!([]);
        args["dryRun"] = json!(true);
        let preview = runtime.run_tool("workflow.run", &args);
        assert_eq!(preview["data"]["sessionBindings"], json!({"2":1,"3":0,"5":0}));
        assert!(runtime.state.read().unwrap().sessions.is_empty());
        assert!(!dir.path().exists());

        args["dryRun"] = json!(false);
        let failed = runtime.run_tool("workflow.run", &args);
        assert_eq!(failed["evidence"]["failedStepIndex"], 4);
        assert_eq!(failed["evidence"]["stepReceipts"]["3"]["nextCursor"], 1);
        let ids = &failed["evidence"]["observationSessionIds"];
        assert_ne!(ids["0"], ids["1"]);
        let retry = runtime.run_tool("workflow.run", &args);
        assert_eq!(retry["evidence"]["stepsRun"], 0);
        assert_eq!(retry["evidence"]["priorFailure"]["observationSessionIds"], *ids);
        {
            let state = runtime.state.read().unwrap();
            assert_eq!(state.sessions.len(), 1);
            assert!(state.sessions.contains_key(ids["0"].as_str().unwrap()));
        }
        let stopped = runtime.run_tool("observe.stop", &json!({"sessionId":ids["0"]}));
        assert_eq!(stopped["data"]["stopped"], true);
        assert!(runtime.state.read().unwrap().sessions.is_empty());
    }

    #[test]
    fn workflow_visual_preflight_blocks_invalid_queries_before_session_creation() {
        let dir = TestWorkflowRuntimeDirectory::new("workflow-visual-preflight");
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string());
        let runtime = Runtime::new(env);
        for (tool, args, field) in [
            ("target.resolve", json!({"kind":"ocr","query":{"text":"Save"}}), "windowHandleHash"),
            ("target.resolve", json!({"kind":"text","sessionId":"s"}), "query.text"),
            ("target.resolve", json!({"kind":"ocr","sessionId":"s","query":{"name":" "}}), "query.name"),
            ("target.resolve", json!({"kind":"ocr","sessionId":"s","query":{"text":"Save","name":3}}), "query.name"),
            ("automation.step", json!({"resolve":{"kind":"text","sessionId":"s",
                "query":{"text":"Save","matchMode":"first"}}}), "resolve.query.matchMode"),
            ("automation.step", json!({"resolve":{"kind":"ocr","windowHandleHash":"w",
                "query":{"name":"Save","caseSensitive":"false"}}}), "resolve.query.caseSensitive"),
            ("observe.waitFor", json!({"condition":"text_present","windowHandleHash":"w",
                "query":{"text":" ","name":"Save"}}), "query.text"),
            ("observe.waitFor", json!({"condition":"text_absent","windowHandleHash":"w",
                "query":{"text":"Save","language":" "}}), "query.language"),
            ("observe.waitFor", json!({"condition":"text_absent","sessionId":"s"}), "sessionId"),
            ("observe.waitFor", json!({"condition":"text_present","query":{"processId":1}}), "query.processId"),
            ("observe.waitFor", json!({"condition":"frame_changed"}), "windowHandleHash"),
            ("observe.waitFor", json!({"condition":"frame_changed","windowHandleHash":"w",
                "query":{"windowHandleHash":"other"}}), "windowHandleHash"),
            ("observe.waitFor", json!({"condition":"frame_changed","windowHandleHash":"w",
                "query":{"region":{"left":u32::MAX,"top":0,"width":1,"height":1}}}), "query.region"),
            ("target.resolve", json!({"kind":"image","windowHandleHash":"w"}), "query"),
            ("target.resolve", json!({"kind":"image","query":{"templatePath":"fake.png"}}), "windowHandleHash"),
            ("target.resolve", json!({"kind":"image","query":{"windowHandleHash":"w",
                "region":{"left":0,"top":0,"width":0,"height":1},"templateBase64":false}}), "query.region.width"),
            ("observe.waitFor", json!({"condition":"image_absent","windowHandleHash":"w",
                "query":{"templatePath":"fake.png","templateBase64":" "}}), "query.templateBase64"),
            ("observe.waitFor", json!({"condition":"image_present","windowHandleHash":"w",
                "query":{"windowHandleHash":"other"}}), "windowHandleHash"),
            ("observe.waitFor", json!({"condition":"image_present","sessionId":"s"}), "sessionId"),
            ("observe.waitFor", json!({"condition":"image_present","query":{"processId":1}}), "query.processId"),
            ("automation.step", json!({"resolve":{"kind":"image","sessionId":" "}}), "resolve.sessionId"),
            ("automation.step", json!({"resolve":{"kind":"image","windowHandleHash":"w",
                "query":{"templatePath":3}}}), "resolve.query.templatePath"),
        ] {
            let result = runtime.run_tool("workflow.run", &json!({"idempotencyKey":"visual-test", "steps":[
                {"tool":"observe.start", "arguments":{"includeWindowSummary":false}},
                {"tool":tool, "arguments":args},
            ]}));
            assert_eq!(result["error"]["code"], "validation_failed", "{result:?}");
            let ev = &result["evidence"];
            assert_eq!(ev["inputPath"], format!("$.steps[1].arguments.{field}"), "{result:?}");
            assert_eq!(ev["stepsRun"], 0);
            assert_eq!(ev["dispatched"], false);
            assert!(!dir.path().exists());
            let state = runtime.state.read().unwrap();
            assert!(state.sessions.is_empty());
            assert!(state.in_flight_plans.is_empty());
            assert!(state.cached_plans.is_empty());
        }
    }

    #[test]
    fn workflow_visual_preview_accepts_scoped_queries_without_capture_or_loading_templates() {
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        let runtime = Runtime::new(env);
        let result = runtime.run_tool("workflow.run", &json!({"dryRun":true,"steps":[
            {"tool":"observe.start","arguments":{"windowHandleHash":"w"}},
            {"tool":"target.resolve","sessionFromStep":0,"arguments":{"kind":"text","query":{
                "name":"Save","matchMode":" ExAct ","language":" en-US ","caseSensitive":true,"occurrence":1.0}}},
            {"tool":"automation.step","arguments":{"resolve":{"kind":"ocr","sessionId":"synthetic",
                "query":{"text":"Save"}}}},
            {"tool":"observe.waitFor","arguments":{"condition":"text_present","query":{"windowHandleHash":"w","text":"OK"}}},
            {"tool":"observe.waitFor","arguments":{"condition":"frame_changed","windowHandleHash":"w",
                "query":{"region":{"left":0,"top":1,"width":u32::MAX,"height":2}}}},
            {"tool":"target.resolve","sessionFromStep":0,"arguments":{"kind":"image","query":{
                "templatePath":"missing.png","region":{"left":0,"top":0,"width":u32::MAX,"height":1}}}},
            {"tool":"automation.step","arguments":{"resolve":{"kind":"image","sessionId":"synthetic",
                "query":{"templateBase64":"not decoded","templatePath":null}}}},
            {"tool":"observe.waitFor","arguments":{"condition":"image_present","windowHandleHash":"W",
                "query":{"windowHandleHash":"w","templatePath":"missing.png"}}}
        ]}));
        assert_eq!(result["ok"], true, "{result:?}");
        assert!(runtime.state.read().unwrap().sessions.is_empty());
    }

    #[test]
    fn workflow_preflights_audit_window_before_creating_sessions_or_reserving_keys() {
        let dir = TestWorkflowRuntimeDirectory::new("workflow-audit-preflight");
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY".into(), "1".into());
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string());
        let runtime = Runtime::new(env);
        for args in [
            json!({"since":"2026-01-01T00:00:00Z", "before":"2026-01-01T08:00:00+08:00"}),
            json!({"since":"2026-01-02T00:00:00Z", "before":"2026-01-01T00:00:00Z"}),
        ] {
            let plan = json!({"idempotencyKey":"audit-bounds", "steps":[
                {"tool":"observe.start", "arguments":{"includeWindowSummary":false}},
                {"tool":"audit.query", "arguments":args},
            ]});
            let result = runtime.run_tool("workflow.run", &plan);
            assert_eq!(result["error"]["code"], "validation_failed");
            let ev = &result["evidence"];
            assert_eq!(ev["inputPath"], "$.steps[1].arguments.before");
            assert_eq!(ev["stepsRun"], 0);
            assert_eq!(ev["auditScanAttempted"], false);
            assert!(!dir.path().exists());
            let state = runtime.state.read().unwrap();
            assert!(state.sessions.is_empty());
            assert!(state.in_flight_plans.is_empty());
            assert!(state.cached_plans.is_empty());
        }
    }

    #[test]
    fn workflow_validates_patched_arguments_before_reserving_or_running_any_step() {
        let dir = TestWorkflowRuntimeDirectory::new("workflow-argument-preflight");
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string());
        let runtime = Runtime::new(env);
        let mut plan = json!({
            "idempotencyKey":"preflight-args",
            "steps":[
                {"tool":"observe.start", "arguments":{"includeWindowSummary":false}},
                {"tool":"observe.events", "arguments":{"sessionId":"test", "limit":0}}
            ]
        });
        for preview in [true, false] {
            plan["dryRun"] = json!(preview);
            let blocked = runtime.run_tool("workflow.run", &plan);
            assert_eq!(blocked["error"]["code"], "validation_failed");
            let ev = &blocked["evidence"];
            assert_eq!(ev["inputPath"], "$.steps[1].arguments.limit");
            assert_eq!(ev["validationReason"], "minimum");
            assert_eq!(ev["failedStepIndex"], 1);
            assert_eq!(ev["failedStep"], "observe.events");
            assert_eq!(ev["stepsRun"], 0);
            assert_eq!(ev["dispatched"], false);
            assert!(ev.get("stepReceipts").is_none());
            assert!(!dir.path().exists());
            let state = runtime.state.read().unwrap();
            assert!(state.sessions.is_empty());
            assert!(state.in_flight_plans.is_empty());
            assert!(state.cached_plans.is_empty());
        }

        plan["dryRun"] = json!(true);
        plan["recoveryPatches"] = json!([{"stepIndex":1, "arguments":{"limit":1.0}}]);
        assert_eq!(runtime.run_tool("workflow.run", &plan)["ok"], true);
        plan["steps"][1]["arguments"]["limit"] = json!(1);
        plan["recoveryPatches"][0]["arguments"]["limit"] = json!(101);
        let invalid_patch = runtime.run_tool("workflow.run", &plan);
        assert_eq!(invalid_patch["evidence"]["validationReason"], "maximum");
        assert_eq!(invalid_patch["evidence"]["inputPath"], "$.steps[1].arguments.limit");

        let mut corrected = json!({
            "steps":[{"tool":"health", "arguments":{"evidenceLevel":"standard"}}],
            "recoveryPatches":[{"stepIndex":0, "arguments":{"maxOutputTokens":500}}],
            "idempotencyKey":"preflight-args"
        });
        let executed = runtime.run_tool("workflow.run", &corrected);
        assert_eq!(executed["ok"], true);
        assert_eq!(executed["evidence"]["stepsRun"], 1);
        corrected["steps"][0]["arguments"]["evidenceLevel"] = json!("summary");
        corrected["recoveryPatches"][0]["arguments"]["maxOutputTokens"] = json!(1000);
        corrected["replayOnly"] = json!(true);
        let replay = runtime.run_tool("workflow.run", &corrected);
        assert_eq!(replay["evidence"]["replayed"], true);
        assert_eq!(replay["evidence"]["stepsRun"], 0);
        assert_eq!(std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap().lines().count(), 1);
    }

    #[test]
    fn workflow_preflights_restore_maximized_after_recovery_patches() {
        let dir = TestWorkflowRuntimeDirectory::new("workflow-restore-normal");
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_WINDOW_RESTORE".into(), "1".into());
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string());
        let runtime = Runtime::new(env);
        for invalid in [Value::Null, json!(1), json!("true"), json!([])] {
            let mut plan = json!({"steps":[
                {"tool":"observe.start","arguments":{"includeWindowSummary":false}},
                {"tool":"window.restore","arguments":{"windowHandleHash":"fixture",
                    "acknowledgeIntrusive":true,"expectedImpact":["windowMayRestore"],"reason":"owned fixture"}}
            ],"recoveryPatches":[{"stepIndex":1,"arguments":{"restoreMaximized":invalid}}]});
            for preview in [true, false] {
                plan["dryRun"] = json!(preview);
                let blocked = runtime.run_tool("workflow.run", &plan);
                assert_eq!(blocked["error"]["code"], "validation_failed", "{blocked:?}");
                assert_eq!(blocked["evidence"]["inputPath"], "$.steps[1].arguments.restoreMaximized");
                assert_eq!(blocked["evidence"]["stepsRun"], 0);
                assert!(runtime.state.read().unwrap().sessions.is_empty());
                assert!(!dir.path().exists());
            }
            plan["dryRun"] = json!(true);
            plan["recoveryPatches"][0]["arguments"]["restoreMaximized"] = json!(true);
            assert_eq!(runtime.run_tool("workflow.run", &plan)["ok"], true);
        }
    }

    #[test]
    fn workflow_rejects_invalid_cached_previews_before_starting_a_session() {
        let dir = TestWorkflowRuntimeDirectory::new("workflow-target-preview");
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string());
        let runtime = Runtime::new(env);
        for (field, invalid, valid, reason, hint) in [
            ("targetId", json!(""), json!("point:unknown"), "minLength", "non-empty string targetId"),
            ("targetId", json!(" \t"), json!("point:unknown"), "pattern", "non-empty string targetId"),
            ("includeScreenshot", json!(true), json!(false), "const", "screenshot.capture"),
        ] {
            let mut plan = json!({
                "idempotencyKey":"preview-preflight",
                "steps":[
                    {"tool":"observe.start", "arguments":{"includeWindowSummary":false}},
                    {"tool":"target.preview", "arguments":{"targetId":"point:unknown"}}
                ]
            });
            plan["steps"][1]["arguments"][field] = invalid.clone();
            for dry_run in [true, false] {
                plan["dryRun"] = json!(dry_run);
                let blocked = runtime.run_tool("workflow.run", &plan);
                assert_eq!(blocked["error"]["code"], "validation_failed");
                assert!(blocked["error"]["message"].as_str().unwrap().contains(hint));
                let ev = &blocked["evidence"];
                assert_eq!(ev["inputPath"], format!("$.steps[1].arguments.{field}"));
                assert_eq!(ev["validationReason"], reason);
                assert_eq!(ev["stepsRun"], 0);
                assert_eq!(ev["captureAttempted"], false);
                assert!(!dir.path().exists());
                let state = runtime.state.read().unwrap();
                assert!(state.sessions.is_empty() && state.in_flight_plans.is_empty() && state.cached_plans.is_empty());
            }
            // Repairing the arguments must not require the target to exist during preview.
            plan["dryRun"] = json!(true);
            plan["recoveryPatches"] = json!([{"stepIndex":1,"arguments":{(field):valid}}]);
            assert_eq!(runtime.run_tool("workflow.run", &plan)["ok"], true);
            plan["steps"][1]["arguments"][field] = valid;
            plan["recoveryPatches"][0]["arguments"][field] = invalid;
            assert_eq!(runtime.run_tool("workflow.run", &plan)["evidence"]["validationReason"], reason);
        }
    }

    #[test]
    fn workflow_preflights_nested_automation_without_looking_up_receipts() {
        let dir = TestWorkflowRuntimeDirectory::new("workflow-automation-preflight");
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string());
        let runtime = Runtime::new(env);
        let region = json!({"left":0,"top":0,"width":2,"height":3});
        for (updates, field, code) in [
            (json!({"verify":{"region":region}}), "verify.region", "validation_failed"),
            (json!({"verify":{"expected":{"condition":"window_present","query":{"titleExact":"A","titleContains":"A"}}}}),
                "verify.expected.query.titleExact", "validation_failed"),
            (json!({"verify":{"expected":{"condition":"uia_disabled","query":{"windowHandleHash":"w","index":1}}}}),
                "verify.expected.query", "validation_failed"),
            (json!({"verify":{"expected":{"condition":"uia_absent","query":{"windowHandleHash":"w"}}}}),
                "verify.expected.query", "validation_failed"),
            (json!({"verify":{"expected":{"condition":"uia_present","query":{"nameExact":"Saved"}}}}),
                "verify.expected.query.windowHandleHash", "validation_failed"),
            (json!({"verify":{"expected":{"condition":"uia_toggle_state","query":{"windowHandleHash":"w","name":"Pin"}}}}),
                "verify.expected.expectedToggleState", "validation_failed"),
            (json!({"resolve":{"kind":"dom","sessionId":"external"}}),
                "resolve.sessionId", "validation_failed"),
            (json!({"resolve":{"kind":"uia","query":{"index":-1}}}),
                "resolve.query.index", "validation_failed"),
            (json!({"resolve":{"kind":"dom"},"verify":{"screenshot":true,"region":region}}),
                "verify.region", "validation_failed"),
            (json!({"verify":{"screenshot":true,"region":{"left":0,"top":0,"width":0,"height":3}}}),
                "verify.region.width", "validation_failed"),
            (json!({"replayOnly":true}), "idempotencyKey", "validation_failed"),
            (json!({"dryRun":true,"replayOnly":true}), "replayOnly", "validation_failed"),
            (json!({"recordAudit":true,"idempotencyKey":"x".repeat(257)}), "idempotencyKey", "validation_failed"),
            (json!({"expectedPlanId":"stale"}), "expectedPlanId", "validation_failed"),
            (json!({"budget":{"maxSteps":1}}), "budget.maxSteps", "budget_exceeded"),
            (json!({"verify":{"screenshot":true},"budget":{"maxScreenshots":0}}),
                "budget.maxScreenshots", "budget_exceeded"),
        ] {
            let mut step = point_plan();
            step.as_object_mut().unwrap().remove("idempotencyKey");
            let mut args = json!({
                "steps":[
                    {"tool":"observe.start", "arguments":{"includeWindowSummary":false}},
                    {"tool":"automation.step", "arguments":step}
                ],
                "recoveryPatches":[{"stepIndex":1, "arguments":updates}]
            });
            for preview in [true, false] {
                args["dryRun"] = json!(preview);
                let blocked = runtime.run_tool("workflow.run", &args);
                assert_eq!(blocked["error"]["code"], code);
                assert_eq!(blocked["evidence"]["inputPath"], format!("$.steps[1].arguments.{field}"));
                assert_eq!(blocked["evidence"]["stepsRun"], 0);
                assert!(runtime.state.read().unwrap().sessions.is_empty());
                assert!(!dir.path().exists());
            }
        }
        let mut nested = point_plan();
        nested["replayOnly"] = json!(true);
        let preview = runtime.run_tool("workflow.run", &json!({
            "steps":[{"tool":"automation.step", "arguments":nested}], "dryRun":true
        }));
        assert_eq!(preview["ok"], true);
        assert_eq!(preview["evidence"]["stepsRun"], 0);
        assert!(!dir.path().exists());
    }

    #[test]
    fn idempotency_blocks_concurrent_workflow_before_target_creation_or_audit() {
        let dir = TestWorkflowRuntimeDirectory::new("workflow-idempotency");
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        env.insert(
            "WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(),
            dir.path().display().to_string(),
        );
        let runtime = Runtime::new(env);
        let tool = crate::tool_by_name("workflow.run").unwrap();
        let args = json!({
            "steps": [{"tool":"target.resolve", "arguments":point_plan()["resolve"]}],
            "idempotencyKey":" shared "
        });
        let plan = build_workflow_plan_checked(args.as_object().unwrap()).unwrap();
        let mut patched = args.clone();
        patched["recoveryPatches"] = json!([{"stepIndex":0,"arguments":{"timeoutMs":100}}]);
        let audit = dir.path().join("audit.jsonl");
        let start = crate::now_ms();
        let original = runtime.run_idempotent_plan(&tool, start, "shared", &plan.current_plan_id, false, || {
            // Hold the first reservation, without holding a Runtime lock or relying on sleeps.
            assert!(runtime.state.try_write().is_ok());
            let pending = std::thread::scope(|scope| {
                scope.spawn(|| runtime.run_tool(tool.name, &args)).join().unwrap()
            });
            assert_eq!(pending["error"]["code"], "observation_cancelled");
            assert_eq!(pending["evidence"]["degradedReason"], "idempotency_in_progress");
            assert_eq!(pending["evidence"]["idempotencyInFlight"], true);
            assert_eq!(pending["evidence"]["stepsRun"], 0);
            assert_eq!(pending["evidence"]["dispatched"], false);
            assert!(pending["evidence"].get("stepReceipts").is_none());
            let conflict = runtime.run_tool(tool.name, &patched);
            assert_eq!(conflict["error"]["code"], "validation_failed");
            assert_eq!(conflict["evidence"]["recordedPlanId"], plan.current_plan_id);
            assert_eq!(conflict["evidence"]["idempotencyInFlight"], true);
            assert!(runtime.state.read().unwrap().targets.is_empty());
            assert!(!audit.exists());
            // The same key in a nested tool must not conflict with the outer workflow.
            assert_eq!(runtime.run_tool("automation.step", &point_plan())["ok"], true);
            runtime.execute_workflow_plan(&tool, start, &plan.current_plan_id, plan.steps, "shared", "")
        });
        assert_eq!(original["ok"], true);
        let replay = runtime.run_tool(tool.name, &args);
        assert_eq!(replay["data"]["replayed"], true);
        assert_eq!(replay["data"]["stepsRun"], 1);
        assert_eq!(replay["evidence"]["stepsRun"], 0);
        assert_eq!(replay["evidence"]["sourceAuditId"], original["data"]["auditId"]);
        let conflict = runtime.run_tool(tool.name, &patched);
        assert_eq!(conflict["error"]["code"], "validation_failed");
        assert_eq!(conflict["evidence"]["idempotencyInFlight"], false);
        assert_eq!(conflict["evidence"]["inputPath"], "$.idempotencyKey");
        assert_eq!(runtime.state.read().unwrap().targets.len(), 2);
        assert_eq!(std::fs::read_to_string(&audit).unwrap().lines().count(), 1);
        std::fs::remove_file(audit).unwrap();
        assert!(
            std::fs::read_dir(dir.path()).unwrap().next().is_none(),
            "runtime directory should be empty after removing audit"
        );
    }

    #[test]
    fn replay_only_never_executes_on_a_missing_receipt() {
        for (name, mut args) in [("automation.step", point_plan()), ("workflow.run", json!({
            "idempotencyKey":"shared", "steps":[{"tool":"health", "arguments":{}}]
        }))] {
            let dir = std::env::temp_dir().join(format!("wcm-replay-{}", crate::trace_id()));
            let mut env = crate::RuntimeEnv::new();
            env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
            env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.display().to_string());
            let rt = Runtime::new(env.clone());
            let audit = dir.join("audit.jsonl");
            args["replayOnly"] = json!(true);
            let missing = rt.run_tool(name, &args);
            assert_eq!(missing["evidence"]["degradedReason"], "idempotency_receipt_unavailable", "{name}: {missing:?}");
            assert_eq!(missing["evidence"]["stepsRun"], 0);
            assert_eq!(missing["error"]["recoverable"], false);
            assert!(rt.state.read().unwrap().targets.is_empty());
            assert!(!audit.exists());
            args["replayOnly"] = json!(false);
            let first = rt.run_tool(name, &args);
            assert_eq!(first["ok"], true, "{name}: {first:?}");
            args["replayOnly"] = json!(true);
            let hit = rt.run_tool(name, &args);
            assert_eq!(hit["data"]["replayed"], true);
            assert_eq!(hit["evidence"]["stepsRun"], 0);
            let restarted = Runtime::new(env).run_tool(name, &args);
            assert_eq!(restarted["evidence"]["degradedReason"], "idempotency_receipt_unavailable");
            for (field, value) in [("dryRun", json!(true)), ("replayOnly", json!("true")), ("idempotencyKey", json!(" "))] {
                let mut invalid = args.clone();
                invalid[field] = value;
                assert_eq!(rt.run_tool(name, &invalid)["error"]["code"], "validation_failed");
            }
            args.as_object_mut().unwrap().remove("idempotencyKey");
            assert_eq!(rt.run_tool(name, &args)["error"]["code"], "validation_failed");
            if name == "workflow.run" {
                assert_eq!(std::fs::read_to_string(&audit).unwrap().lines().count(), 1);
                std::fs::remove_file(audit).unwrap();
                std::fs::remove_dir(dir).unwrap();
            }
        }
    }

    #[test]
    fn automation_step_preserves_resolve_failure_recoverability() {
        for keyed in [false, true] {
            for (session_id, code, recoverable) in [
                (" ", "validation_failed", false),
                ("missing-retry-session", "target_not_found", true),
            ] {
                let runtime = Runtime::new(crate::RuntimeEnv::new());
                // Valid geometry reaches target.resolve instead of failing plan preflight.
                let mut args = json!({
                    "resolve": {
                        "kind":"point", "bounds":{"left":5,"top":5,"width":0,"height":0},
                        "sessionId":session_id
                    },
                    "action":{"type":"preview"}
                });
                if keyed {
                    args["idempotencyKey"] = json!("resolve-retry");
                }
                let result = runtime.run_tool("automation.step", &args);
                assert_eq!(result["ok"], false);
                assert_eq!(result["error"]["code"], code);
                let evidence = &result["evidence"];
                assert_eq!(evidence["failedStep"], "target.resolve");
                assert_eq!(evidence["resolveResult"]["error"]["recoverable"], recoverable);
                assert_eq!(result["error"]["recoverable"], recoverable, "keyed={keyed}, sessionId={session_id:?}");
                assert_eq!(evidence["resolveResult"]["evidence"]["inputPath"], "$.sessionId");
                assert_eq!(evidence["stepsRun"], 1);
                assert_eq!(evidence["actionAttempted"], false);
                assert_eq!(evidence["dispatched"], false);
                assert!(evidence.get("actionResult").is_none());
                assert!(runtime.state.read().unwrap().targets.is_empty());
            }
        }
    }

    #[test]
    fn automation_step_preserves_screenshot_validation_failure_without_a_key() {
        let runtime = Runtime::new(crate::RuntimeEnv::new());
        let mut args = point_plan();
        args.as_object_mut().unwrap().remove("idempotencyKey");
        args["verify"] = json!({"screenshot":true});
        let result = runtime.run_tool("automation.step", &args);
        assert_eq!(result["ok"], false);
        assert_eq!(result["error"]["code"], "validation_failed");
        let evidence = &result["evidence"];
        assert_eq!(evidence["failedStep"], "screenshot.capture");
        assert_eq!(evidence["stepsRun"], 3);
        assert_eq!(evidence["actionResult"]["evidence"]["dispatched"], false);
        assert_eq!(evidence["screenshotResult"]["error"]["recoverable"], false);
        assert_eq!(result["error"]["recoverable"], false);
        assert_eq!(evidence["screenshotResult"]["evidence"]["captureAttempted"], false);
    }

    #[test]
    fn automation_step_keeps_undispatched_throttled_screenshot_recoverable() {
        for keyed in [false, true] {
            let runtime = Runtime::new(crate::RuntimeEnv::new());
            // Reserve the capture in memory; no real capture or window lookup may run.
            runtime.state.write().unwrap().screenshot_in_flight = true;
            let mut args = point_plan();
            if !keyed {
                args.as_object_mut().unwrap().remove("idempotencyKey");
            }
            args["resolve"]["windowHandleHash"] = json!("synthetic-throttled-window");
            args["verify"] = json!({"screenshot":true});
            let result = runtime.run_tool("automation.step", &args);
            assert_eq!(result["ok"], false);
            assert_eq!(result["error"]["code"], "budget_exceeded");
            assert_eq!(result["error"]["recoverable"], true);
            let evidence = &result["evidence"];
            assert_eq!(evidence["failedStep"], "screenshot.capture");
            assert_eq!(evidence["actionResult"]["evidence"]["dispatched"], false);
            assert_eq!(evidence["screenshotResult"]["error"]["recoverable"], true);
            assert_eq!(evidence["screenshotResult"]["evidence"]["degradedReason"], "screenshot_in_progress");
            assert_eq!(evidence["screenshotResult"]["evidence"]["captureAttempted"], false);
            assert_ne!(evidence.get("idempotencyKeyConsumed"), Some(&json!(true)));
        }
    }

    #[test]
    fn automation_step_audit_only_records_execution_and_survives_restart() {
        let dir = TestWorkflowRuntimeDirectory::new("step-audit");
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string());
        let runtime = Runtime::new(env.clone());
        let mut args = point_plan();
        args["resolve"]["sessionId"] = json!("not-stored-session");
        args["reason"] = json!("not-stored-reason");
        args["idempotencyKey"] = json!(format!(" {} ", "界".repeat(256)));
        args["dryRun"] = json!(true);
        let preview = runtime.run_tool("automation.step", &args);
        assert_eq!(preview["ok"], true);
        args["dryRun"] = json!(false);
        args["recordAudit"] = json!("true");
        let invalid = runtime.run_tool("automation.step", &args);
        assert_eq!(invalid["evidence"]["inputPath"], "$.recordAudit");
        args["recordAudit"] = json!(true);
        args["expectedPlanId"] = preview["data"]["planId"].clone();
        args["dryRun"] = json!(true);
        assert_eq!(runtime.run_tool("automation.step", &args)["ok"], true);
        args["dryRun"] = json!(false);
        args["replayOnly"] = json!(true);
        let missing = runtime.run_tool("automation.step", &args);
        assert_eq!(missing["evidence"]["degradedReason"], "idempotency_receipt_unavailable");
        assert!(!dir.path().exists());
        args["replayOnly"] = json!(false);
        let failed = runtime.run_tool("automation.step", &args);
        assert_eq!(failed["error"]["code"], "target_not_found");
        assert_eq!(failed["evidence"]["auditRecorded"], true);
        assert!(failed["evidence"].get("idempotencyKeyConsumed").is_none());
        assert_eq!(runtime.run_tool("audit.query", &json!({}))["error"]["code"], "capability_disabled");
        drop(runtime);
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY".into(), "1".into());
        let query = Runtime::new(env).run_tool("audit.query", &json!({
            "action":"automation.step", "outcome":"failure", "includeSummary":true,
            "planId":args["expectedPlanId"], "idempotencyKey":args["idempotencyKey"]
        }));
        assert_eq!(query["data"]["count"], 1);
        let record = &query["data"]["records"][0];
        assert_eq!(record["auditId"], failed["evidence"]["auditId"]);
        assert_eq!(record["summary"], json!({
            "actionAttempted":false, "actionDispatched":false, "windowEffectPossible":false,
            "stepsRun":1, "failedStep":"target.resolve"
        }));
        let log = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
        assert!(!log.contains("not-stored"));
    }

    #[test]
    fn automation_step_audit_write_failure_preserves_success_and_replay() {
        let dir = TestWorkflowRuntimeDirectory::new("step-audit-write-failure");
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string());
        let runtime = Runtime::new(env);
        let path = dir.path().join("audit.jsonl");
        std::fs::create_dir_all(&path).unwrap();
        let mut args = point_plan();
        args["recordAudit"] = json!(true);
        let first = runtime.run_tool("automation.step", &args);
        assert_eq!(first["ok"], true);
        assert_eq!(first["evidence"]["auditRecorded"], false);
        assert!(first["data"].get("auditId").is_none());
        std::fs::remove_dir(&path).unwrap();
        let cached = runtime.run_tool("automation.step", &args);
        assert_eq!(cached["data"]["replayed"], true);
        assert!(cached["evidence"].get("sourceAuditId").is_none());
        assert!(!path.exists());
    }

    #[test]
    fn failed_automation_step_keeps_key_after_dispatch_or_window_wake() {
        let tool = crate::catalog::tool_by_name("automation.step").unwrap();
        for (dispatch, wake) in [(json!(true), false), (Value::Null, false), (json!(false), true)] {
            let dir = TestWorkflowRuntimeDirectory::new("step-audit-dispatch");
            let mut env = crate::RuntimeEnv::new();
            env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string());
            let runtime = Runtime::new(env);
            let receipt = json!({"ok":false, "error":{"recoverable":true}, "evidence":{
                "failedStep":"screenshot.capture", "actionAttempted":true, "conditionVerified":true,
                "resolveResult":{"evidence":{"minimizedWakeAttempted":wake}},
                "actionResult":{"evidence":{"dispatched":dispatch}},
                "screenshotResult":{"evidence":{"dispatched":false}}
            }});
            let first = runtime.run_idempotent_plan(&tool, 0, "key", "plan", false, || {
                let mut result = receipt.as_object().unwrap().clone();
                runtime.record_step_audit(&tool, "plan", "key", &mut result);
                result
            });
            let retry = runtime.run_idempotent_plan(&tool, 0, "key", "plan", false, || panic!("step repeated"));
            let log = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
            let entry = serde_json::from_str::<Value>(&log).unwrap();
            assert_eq!(entry["summary"]["actionDispatched"], dispatch);
            assert_eq!(entry["summary"]["windowEffectPossible"], wake);
            assert_eq!(entry["summary"]["conditionVerified"], true);
            assert_eq!(retry["evidence"]["sourceAuditId"], entry["auditId"]);
            assert_eq!(first["error"]["recoverable"], false);
            assert_eq!(first["evidence"]["idempotencyKeyConsumed"], true);
            assert_eq!(retry["error"]["recoverable"], false);
            assert_eq!(retry["evidence"]["stepsRun"], 0);
            assert_eq!(retry["evidence"]["priorFailure"]["failedStep"], "screenshot.capture");
            let summary = summarize_evidence(retry.get("evidence"));
            assert_eq!(summary["priorFailure"]["actionDispatched"], dispatch);
            assert_eq!(summary["priorFailure"]["windowEffectPossible"], wake);
            let changed = runtime.run_idempotent_plan(&tool, 0, "key", "other", false, || panic!("key rebound"));
            assert_eq!(changed["error"]["code"], "validation_failed");
        }
    }

    #[test]
    fn step_replay_distinguishes_cached_missing_and_replaced_targets_without_resolving() {
        let runtime = Runtime::new(crate::RuntimeEnv::new());
        let mut args = point_plan();
        let first = runtime.run_tool("automation.step", &args);
        let id = first["data"]["targetId"].as_str().unwrap();
        assert!(first["data"].get("targetCacheStatus").is_none());
        assert_eq!(first["evidence"]["actionResult"]["evidence"]["cacheOnly"], true);
        assert!(first["evidence"].get("previewResult").is_none());
        args["replayOnly"] = json!(true);
        let check = |expected: &str| {
            let replay = runtime.run_tool("automation.step", &args);
            assert_eq!(replay["ok"], true);
            assert_eq!(replay["data"]["targetId"], id);
            assert_eq!(replay["data"]["replayed"], true);
            assert_eq!(replay["data"]["stepsRun"], 2);
            assert_eq!(replay["evidence"]["stepsRun"], 0);
            assert_eq!(replay["evidence"]["verified"], false);
            assert!(replay["evidence"].get("actionResult").is_none());
            assert!(replay["evidence"].get("previewResult").is_none());
            assert_eq!(replay["evidence"]["dispatched"], false);
            let brief = crate::result::apply_evidence_level(replay, Some("summary"), None);
            assert_eq!(brief["summary"]["targetCacheStatus"], expected);
            if expected != "cached" {
                assert!(brief["warnings"][0].as_str().unwrap().contains("target.resolve"));
            }
        };
        // Looking up a receipt must not promote the original entry in the eviction queue.
        for i in 0..(crate::runtime::MAX_TARGETS - 1) {
            runtime.set_target(format!("filler:{i}"), JsonObject::new());
        }
        check("cached");
        runtime.set_target("last", JsonObject::new());
        check("missing");
        assert!(runtime.get_target(id).is_none());
        // UIA and DOM IDs can be reused by a later resolution.
        let replacement = json!({"targetId":id, "name":"subsequent observation"});
        runtime.set_target(id, replacement.as_object().unwrap().clone());
        check("replaced");
        assert_eq!(&runtime.get_target(id).unwrap(), replacement.as_object().unwrap());
    }

    #[test]
    fn step_replay_does_not_claim_a_target_replaced_before_completion() {
        let runtime = Runtime::new(crate::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("automation.step").unwrap();
        let mut args = point_plan();
        args.as_object_mut().unwrap().remove("idempotencyKey");
        let first = runtime.run_idempotent_plan(&tool, 0, "key", "plan", false, || {
            let result = runtime.run_tool("automation.step", &args);
            let id = result["data"]["targetId"].as_str().unwrap();
            runtime.set_target(id, json!({"targetId":id}).as_object().unwrap().clone());
            result
        });
        let replay = runtime.run_idempotent_plan(&tool, 0, "key", "plan", false, || panic!("step repeated"));
        assert_eq!(replay["data"]["targetId"], first["data"]["targetId"]);
        assert_eq!(replay["data"]["targetCacheStatus"], "unknown");
        assert_eq!(replay["warnings"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn idempotency_releases_failed_steps_and_distinguishes_replay_from_a_new_observation() {
        let runtime = Runtime::new(crate::RuntimeEnv::new());
        let mut args = point_plan();
        args["verify"] = json!({"screenshot":true});
        // This point has no window binding. The two earlier stages must survive the failure.
        let failed = runtime.run_tool("automation.step", &args);
        assert_eq!(failed["ok"], false);
        assert_eq!(failed["evidence"]["stepsRun"], 3);
        assert_eq!(failed["evidence"]["actionResult"]["evidence"]["previewOnly"], true);
        assert_eq!(failed["evidence"]["screenshotResult"]["evidence"]["captureAttempted"], false);
        assert_eq!(failed["evidence"]["failedStep"], "screenshot.capture");
        assert_eq!(failed["evidence"]["screenshotResult"]["error"]["recoverable"], false);
        assert_eq!(failed["error"]["recoverable"], false);
        assert_ne!(failed["evidence"].get("idempotencyKeyConsumed"), Some(&json!(true)));

        let args = point_plan();
        let mut dry = args.clone();
        dry["dryRun"] = json!(true);
        let planned = runtime.run_tool("automation.step", &dry);
        assert_eq!(planned["evidence"]["stepsRun"], 0);
        let first = runtime.run_tool("automation.step", &args);
        assert_eq!(first["data"]["replayed"], false);
        assert_eq!(first["evidence"]["stepsRun"], 2);
        assert_eq!(first["data"]["planId"], planned["data"]["planId"]);
        let replay = runtime.run_tool("automation.step", &args);
        assert_eq!(replay["data"]["targetId"], first["data"]["targetId"]);
        assert_eq!(replay["data"]["stepsRun"], 2);
        assert_eq!(replay["evidence"]["stepsRun"], 0);
        assert_eq!(replay["evidence"]["replayed"], true);
        assert_eq!(replay["evidence"]["visualChangeObserved"], Value::Null);
        for field in ["captureAttempted", "minimizedWakeAttempted", "actionAttempted", "dispatched", "verified"] {
            assert_eq!(replay["evidence"][field], false, "{field}");
        }
        for field in ["actionResult", "resolveResult", "foregroundPreserved", "cursorPreserved"] {
            assert!(replay["evidence"].get(field).is_none());
        }
        assert_eq!(runtime.state.read().unwrap().targets.len(), 2);
    }

    #[test]
    fn partial_workflow_failure_blocks_replay_after_publishing_admin_request() {
        let dir = TestWorkflowRuntimeDirectory::new("workflow-partial");
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        env.insert(
            "WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(),
            dir.path().display().to_string(),
        );
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_ADMIN_REQUEST".into(), "1".into());
        let runtime = Runtime::new(env);
        let args = json!({
            "idempotencyKey": "workflow-partial-admin",
            "steps": [
                {"tool": "admin.request", "arguments": {"action": "fixture", "reason": "fixture"}},
                {"tool": "admin.request", "arguments": {"action": ""}}
            ]
        });

        let first = runtime.run_tool("workflow.run", &args);
        let count_after_first = std::fs::read_dir(dir.path().join("admin-requests"))
            .unwrap()
            .count();
        let first_request_id = first["evidence"]["adminRequestIds"]["0"].clone();
        let retry = runtime.run_tool("workflow.run", &args);
        let mut changed_plan = args.clone();
        changed_plan["recoveryPatches"] = json!([
            {"stepIndex": 1, "arguments": {"action": "recovered"}}
        ]);
        let changed_plan_retry = runtime.run_tool("workflow.run", &changed_plan);
        let count_after_retries = std::fs::read_dir(dir.path().join("admin-requests"))
            .unwrap()
            .count();

        assert_eq!(count_after_first, 1, "workflow result: {first:?}");
        assert_eq!(count_after_retries, 1, "retry must not publish another request");
        assert_eq!(first["ok"], false);
        assert_eq!(first["evidence"]["failedStepIndex"], 1);
        assert_eq!(first["evidence"]["idempotencyKeyConsumed"], true);
        assert_eq!(first["error"]["recoverable"], false);
        assert_eq!(retry["ok"], false);
        assert_eq!(retry["error"]["code"], "observation_cancelled");
        assert_eq!(retry["error"]["recoverable"], false);
        assert_eq!(retry["evidence"]["degradedReason"], "prior_workflow_side_effect");
        assert_eq!(retry["evidence"]["stepsRun"], 0);
        assert_eq!(retry["evidence"]["priorFailure"]["failedStepIndex"], 1);
        assert_eq!(retry["evidence"]["priorFailure"]["adminRequestIds"]["0"], first_request_id);
        assert_eq!(changed_plan_retry["error"]["code"], "validation_failed");
        assert_eq!(changed_plan_retry["evidence"]["inputPath"], "$.idempotencyKey");
    }

    #[test]
    fn workflow_idempotency_blocks_recreating_resources_after_partial_failure() {
        let dir = TestWorkflowRuntimeDirectory::new("workflow-partial-resources");
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string());
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_ADMIN_REQUEST".into(), "1".into());
        let runtime = Runtime::new(env);
        let args = json!({
            "idempotencyKey": " partial ",
            "steps": [
                {"tool":"observe.start","arguments":{"includeWindowSummary":false}},
                {"tool":"admin.request","arguments":{"action":"fixture","reason":"test"}},
                {"tool":"target.preview","arguments":{"targetId":"point:missing"}}
            ]
        });
        let first = runtime.run_tool("workflow.run", &args);
        let audit_after_first = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
        assert_eq!(first["ok"], false);
        assert_eq!(first["evidence"]["failedStepIndex"], 2);
        assert_eq!(runtime.state.read().unwrap().sessions.len(), 1);
        assert_eq!(std::fs::read_dir(dir.path().join("admin-requests")).unwrap().count(), 1);
        assert_eq!(audit_after_first.lines().count(), 2);

        let retry = runtime.run_tool("workflow.run", &args);
        let conflict = runtime.run_tool("workflow.run", &json!({
            "idempotencyKey":"partial","steps":[{"tool":"health"}]
        }));
        assert_eq!(runtime.state.read().unwrap().sessions.len(), 1);
        assert_eq!(std::fs::read_dir(dir.path().join("admin-requests")).unwrap().count(), 1);
        assert_eq!(std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap(), audit_after_first);
        assert_eq!(retry["ok"], false);
        let evidence = &retry["evidence"];
        assert_eq!(evidence["degradedReason"], "prior_workflow_side_effect");
        assert_eq!(evidence["stepsRun"], 0);
        assert_eq!(evidence["dispatched"], false);
        assert_eq!(evidence["priorFailure"]["failedStepIndex"], 2);
        assert_eq!(evidence["sourceAuditId"], first["evidence"]["auditId"]);
        let source_audit_id = evidence["sourceAuditId"].as_str().unwrap();
        assert!(!source_audit_id.is_empty());
        assert!(audit_after_first.contains(source_audit_id));
        assert_eq!(evidence["priorFailure"]["adminRequestIds"]["1"], first["evidence"]["adminRequestIds"]["1"]);
        assert_eq!(evidence["priorFailure"]["observationSessionIds"]["0"], first["evidence"]["observationSessionIds"]["0"]);
        assert!(evidence.get("stepReceipts").is_none());
        assert!(runtime.get_completed_idempotency_record("workflow.run:partial").is_none());
        assert_eq!(conflict["error"]["code"], "validation_failed");
        assert_eq!(conflict["evidence"]["recordedPlanId"], first["evidence"]["planId"]);
        assert_eq!(conflict["evidence"]["stepsRun"], 0);
        let stop = runtime.run_tool("observe.stop", &json!({
            "sessionId":evidence["priorFailure"]["observationSessionIds"]["0"]
        }));
        assert_eq!(stop["data"]["stopped"], true);
    }

    #[test]
    fn workflow_reports_a_failed_start_cleanup_handle_only_when_retry_is_available() {
        let mut ids = JsonObject::new();
        let mut failed = json!({
            "ok": false,
            "evidence": {
                "sessionId": "obs_cleanup", "sessionStored": false,
                "nativeCleanupRetryAvailable": false, "windowHandleHash": "not-for-audit",
            },
        });
        record_workflow_resource(&mut ids, 0, "observe.start", failed.as_object().unwrap());
        assert!(ids.is_empty());
        failed["evidence"]["nativeCleanupRetryAvailable"] = json!(true);
        record_workflow_resource(&mut ids, 0, "observe.stop", failed.as_object().unwrap());
        assert!(ids.is_empty());

        let started = json!({"ok": true, "data": {"sessionId": "obs_active"}});
        record_workflow_resource(&mut ids, 0, "observe.start", started.as_object().unwrap());
        record_workflow_resource(&mut ids, 1, "observe.start", failed.as_object().unwrap());
        assert_eq!(Value::Object(ids), json!({
            "observationSessionIds": {"0": "obs_active"},
            "observationCleanupSessionId": "obs_cleanup",
        }));
    }

    #[test]
    fn workflow_wait_only_counts_wake_receipts_not_passive_observations() {
        for (ok, evidence, expected) in [
            (true, json!({"minimizedWakeAttempted":true}), true),
            (false, json!({"lastObservation":{"minimizedWakeApplied":true}}), true),
            (false, json!({"minimizedWakeAttempted":false,"lastObservation":{"wokeFromMinimized":true}}), true),
            (false, json!({"sessionId":"watch","foregroundChanged":true}), false),
            (true, json!({"minimizedWakeAttempted":false,"matched":true}), false),
        ] {
            let result = json!({"ok":ok,"evidence":evidence});
            assert_eq!(
                workflow_step_may_have_side_effect("observe.waitFor", result.as_object().unwrap()),
                expected, "{result}",
            );
        }
    }

    #[test]
    fn workflow_resolve_only_counts_its_own_wake_attempts() {
        for (ok, evidence, expected) in [
            (false, json!({"minimizedWakeAttempted":true,"dispatched":false}), true),
            (true, json!({"minimizedWakeApplied":true}), true),
            (false, json!({"wokeFromMinimized":true,"degradedReason":"image_match_budget_exceeded"}), true),
            (true, json!({"foregroundChanged":true,"windowStateChanged":true}), false),
            (false, json!({"minimizedStrategy":"background_wake","minimizedWakeAttempted":false}), false),
        ] {
            let result = json!({"ok":ok,"evidence":evidence});
            assert_eq!(
                workflow_step_may_have_side_effect("target.resolve", result.as_object().unwrap()),
                expected, "{result}",
            );
        }
    }

    #[test]
    fn workflow_distinguishes_saved_screenshots_from_uncommitted_output() {
        for (ok, evidence, expected) in [
            (true, json!({"captureOutputCompleted":true,"pngReadAttempted":false,"captureReliable":false}), true),
            (false, json!({"captureOutputCompleted":true,"pngReadAttempted":true,"captureOutputDelivered":false}), true),
            (false, json!({"captureOutputCompleted":true,"captureStage":"output_commit","captureOutputDelivered":false}), false),
            (false, json!({"captureOutputWriteAttempted":true,"captureOutputCompleted":false}), false),
            (false, json!({"minimizedWakeAttempted":true,"captureOutputCompleted":false}), true),
        ] {
            let result = json!({"ok":ok,"evidence":evidence});
            assert_eq!(
                workflow_step_may_have_side_effect("screenshot.capture", result.as_object().unwrap()),
                expected, "{result}",
            );
            let step = json!({"ok":ok, "evidence":{
                "actionResult":{"ok":true,"evidence":{"dispatched":false}},
                "screenshotResult":result,
            }});
            assert_eq!(
                workflow_step_may_have_side_effect("automation.step", step.as_object().unwrap()),
                expected, "{step}",
            );
        }
        let replay = json!({"ok":true,"data":{
            "replayed":true,"savedScreenshot":{"fileName":"earlier.png"}
        },"evidence":{"stepsRun":0}});
        assert!(!workflow_step_may_have_side_effect("automation.step", replay.as_object().unwrap()));
        assert!(saved_screenshot_result("automation.step", replay.as_object().unwrap()).is_none());
    }

    #[test]
    fn workflow_saved_screenshot_identifies_the_crop_for_direct_and_nested_captures() {
        let region = json!({"left":9,"top":1,"width":20,"height":7});
        let capture = json!({"ok":true,"data":{
            "path":"private/runtime/screenshots/shot_region.png", "captureReliable":true,
            "pngPlaceholder":false, "captureRegion":region, "pngBase64":"not in receipt",
        }});
        let nested = json!({"ok":true,"evidence":{"screenshotResult":capture}});
        for (tool, result) in [("screenshot.capture", capture), ("automation.step", nested)] {
            let saved = saved_screenshot_result(tool, result.as_object().unwrap())
                .and_then(screenshot_file_receipt);
            assert_eq!(saved, Some(json!({
                "fileName":"shot_region.png", "captureReliable":true, "pngPlaceholder":false,
                "captureRegion":region,
            })));
        }
    }

    #[test]
    fn workflow_saved_screenshot_retains_placeholder_and_failed_inline_read_without_private_paths() {
        let failure = json!({"ok":false,"evidence":{
            "path":"private/runtime/screenshots/shot_fixture.png", "captureOutputCompleted":true,
            "pngReadAttempted":true, "pngReadFailureReason":"inline_png_read_failed",
            "pngReadError":"private failure detail", "captureReliable":false, "pngPlaceholder":true,
        }});
        let saved = saved_screenshot_result("screenshot.capture", failure.as_object().unwrap())
            .and_then(screenshot_file_receipt);
        assert_eq!(saved, Some(json!({
            "fileName":"shot_fixture.png", "captureReliable":false, "pngPlaceholder":true,
            "pngReadFailureReason":"inline_png_read_failed",
        })));
    }

    #[test]
    fn semantic_workflow_failures_keep_dispatch_side_effect_state() {
        for action in ["scrollIntoView", "setRangeValue", "setToggleState", "expand", "collapse"] {
            for (dispatched, possible, expected) in [(Some(false), false, false), (Some(true), false, true), (None, true, true)] {
                let result = json!({"ok":false, "evidence":{
                    "action":action, "dispatched":dispatched, "partialDispatchPossible":possible,
                    "dispatchPrimitiveAttempts":usize::from(possible || dispatched == Some(true)),
                }});
                assert_eq!(workflow_step_may_have_side_effect("action.interact", result.as_object().unwrap()), expected);
            }
        }
    }

    #[test]
    fn workflow_side_effect_detection_covers_nested_and_secondary_receipts() {
        let frame = json!({"ok":false,"evidence":{"frameObservation":{"baselineReset":true}}});
        assert!(workflow_step_may_have_side_effect("observe.snapshot", frame.as_object().unwrap()));
        for name in ["observe.events", "observe.snapshot"] {
            for (ok, refreshed, drained) in [
                (true, false, false),
                (true, false, true),
                (false, true, false),
                (false, false, false),
            ] {
                let result = json!({"ok":ok, "evidence":{
                    "windowRefreshApplied":refreshed, "nativeEventBufferDrained":drained,
                }});
                assert_eq!(workflow_step_may_have_side_effect(name, result.as_object().unwrap()),
                           refreshed || drained, "{name}: {result}");
            }
        }
        for name in ["window.focus", "window.restore"] {
            for dispatched in [true, false] {
                let result = json!({"ok": false, "error": {"code": "verification_failed"},
                    "evidence": {"dispatched": dispatched, "verified": false,
                        "foregroundChanged": false, "restoreApplied": false}});
                assert_eq!(workflow_step_may_have_side_effect(name, result.as_object().unwrap()), dispatched);
            }
        }
        let has_effect = |tool: &str, result: Value| {
            workflow_step_may_have_side_effect(tool, result.as_object().unwrap())
        };

        assert!(has_effect(
            "clipboard.set",
            json!({"ok": true, "evidence": {"wroteText": true}})
        ));
        assert!(has_effect(
            "action.click",
            json!({"ok": true, "data": {"dispatched": true}})
        ));
        assert!(has_effect(
            "action.select",
            json!({"ok": false, "data": {"dispatchPrimitiveAttempts": 2}})
        ));
        assert!(!has_effect(
            "exec.run",
            json!({"ok": false, "evidence": {"processSpawnAttempted": true, "dispatched": false}})
        ));
        assert!(has_effect(
            "exec.run",
            json!({"ok": false, "evidence": {"processSpawnAttempted": true, "dispatched": true}})
        ));
        assert!(has_effect(
            "exec.run",
            json!({"ok": false, "evidence": {"processSpawnAttempted": true}})
        ));
        assert!(has_effect(
            "automation.step",
            json!({"ok": false, "evidence": {"actionResult": {"evidence": {"dispatched": true}}}})
        ));
        assert!(has_effect(
            "observe.start",
            json!({"ok": true, "data": {"sessionId": "session-1"}})
        ));
        for tool in ["observe.snapshot", "observe.events"] {
            assert!(
                has_effect(
                    tool,
                    json!({"ok": false, "evidence": {"nativeEventBufferDrained": true}})
                ),
                "{tool} must preserve a drained native UIA buffer on a later failure"
            );
            assert!(
                !has_effect(
                    tool,
                    json!({"ok": false, "evidence": {"nativeEventBufferDrained": false}})
                ),
                "{tool} must not infer a drain when its receipt explicitly denies one"
            );
        }
        assert!(has_effect(
            "window.isolation",
            json!({"ok": true, "data": {"action": "move_to_desktop"}})
        ));
        assert!(!has_effect(
            "window.isolation",
            json!({"ok": true, "data": {"action": "inspect"}})
        ));
        assert!(!has_effect(
            "health",
            json!({"ok": true, "data": {"previous": {"dispatched": true}}})
        ));
        assert!(!has_effect(
            "action.click",
            json!({"ok": false, "evidence": {"dispatched": false, "dispatchPrimitiveAttempts": 0}})
        ));
        assert!(!has_effect(
            "exec.run",
            json!({"ok": false, "evidence": {"processSpawnAttempted": true, "dispatched": false}})
        ));
        assert!(has_effect(
            "exec.run",
            json!({"ok": false, "evidence": {"processSpawnAttempted": true}})
        ));
        assert!(!has_effect(
            "maa.run",
            json!({"ok": true, "evidence": {"simulated": true, "pipelineExecuted": false, "dispatched": false, "verified": false}})
        ));
        assert!(has_effect(
            "maa.run",
            json!({"ok": true, "evidence": {"pipelineExecuted": true}})
        ));
    }

    #[test]
    fn simulated_maa_success_does_not_consume_workflow_idempotency_key() {
        let dir = TestWorkflowRuntimeDirectory::new("workflow-maa-mock");
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        env.insert("WINDOWS_CONTROL_MCP_MAA_MODE".into(), "mock".into());
        env.insert(
            "WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(),
            dir.path().display().to_string(),
        );
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_ADMIN_REQUEST".into(), "1".into());
        let runtime = Runtime::new(env);
        let args = json!({
            "idempotencyKey": "maa-simulated",
            "steps": [
                {"tool": "maa.run", "arguments": {
                    "pipeline": {"check": {"action": "DoNothing"}},
                    "dryRun": false, "execute": true
                }},
                {"tool": "admin.request", "arguments": {"action": "", "reason": "fixture"}}
            ]
        });

        let first = runtime.run_tool("workflow.run", &args);
        let retry = runtime.run_tool("workflow.run", &args);

        for result in [first, retry] {
            assert_eq!(result["ok"], false);
            assert_eq!(result["error"]["code"], "validation_failed");
            assert_eq!(result["evidence"]["stepsRun"], 2);
            assert!(result["evidence"].get("idempotencyKeyConsumed").is_none());
        }
    }

    #[test]
    fn idempotency_releases_on_unwind_and_refuses_unavailable_state() {
        let runtime = Runtime::new(crate::RuntimeEnv::new());
        let tool = crate::tool_by_name("automation.step").unwrap();
        let args = point_plan();
        let plan = build_automation_plan_checked(args.as_object().unwrap()).unwrap();
        let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            runtime.run_idempotent_plan(&tool, crate::now_ms(), "shared", &plan.current_plan_id, false, || {
                let pending = runtime.run_tool(tool.name, &args);
                assert_eq!(pending["error"]["code"], "observation_cancelled");
                panic!("controlled plan unwind");
            });
        }));
        assert_eq!(unwind.unwrap_err().downcast_ref::<&str>(), Some(&"controlled plan unwind"));
        let first = runtime.run_tool(tool.name, &args);
        assert_eq!(first["data"]["replayed"], false);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _state = runtime.state.write().unwrap();
            panic!("controlled storage poison");
        }));
        let blocked = runtime.run_tool(tool.name, &args);
        assert_eq!(blocked["error"]["code"], "internal_error");
        assert_eq!(blocked["evidence"]["degradedReason"], "idempotency_state_unavailable");
        assert_eq!(blocked["evidence"]["stepsRun"], 0);
        assert_eq!(blocked["evidence"]["dispatched"], false);
    }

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
    fn workflow_document_offset_preflights_cached_dom_before_any_step() {
        let mut env = crate::types::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into());
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT".into(), "0".into());
        let runtime = Runtime::new(env);
        runtime.set_target("dom", json!({"kind":"dom"}).as_object().unwrap().clone());
        for preview in [false,true] {
            for patched in [false,true] {
                let mut plan = json!({"dryRun":preview,"steps":[
                    {"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":"never_resolved"}},
                    {"tool":"target.read","arguments":{"targetId":"dom","includeText":true}}
                ]});
                if patched {
                    plan["recoveryPatches"] = json!([{"stepIndex":1,"arguments":{"textOffset":0}}]);
                } else {
                    plan["steps"][1]["arguments"]["textOffset"] = json!(0);
                }
                let result = runtime.run_tool("workflow.run", &plan);
                assert_eq!(result["error"]["code"], "validation_failed", "{result:?}");
                assert_eq!(result["evidence"]["inputPath"], "$.steps[1].arguments.textOffset");
                assert_eq!(result["evidence"]["stepsRun"], 0);
                assert_eq!(result["evidence"]["dispatched"], false);
            }
        }
    }

    #[test]
    fn workflow_selection_read_preflights_patched_flags_before_resolution() {
        let mut env = crate::types::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into());
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT".into(), "0".into());
        let runtime = Runtime::new(env);
        let base = json!({"dryRun":true,"steps":[
            {"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":"fixture"}},
            {"tool":"target.read","targetFromStep":0,"arguments":{"includeText":true,"textScope":"selection"}}
        ]});
        assert_eq!(runtime.run_tool("workflow.run", &base)["ok"], true);
        for preview in [false, true] {
            for include in [json!(false), json!(null)] {
                let mut args = base.clone();
                args["dryRun"] = json!(preview);
                args["recoveryPatches"] = json!([{"stepIndex":1,"arguments":{"includeText":include}}]);
                let result = runtime.run_tool("workflow.run", &args);
                assert_eq!(result["error"]["code"], "validation_failed", "{result:?}");
                assert_eq!(result["evidence"]["inputPath"], "$.steps[1].arguments.includeText");
                assert_eq!(result["evidence"]["stepsRun"], 0);
                assert_eq!(result["evidence"]["dispatched"], false);
            }
        }
    }

    #[test]
    fn workflow_document_receipts_and_idempotent_replay_omit_body() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let read = json!({"ok":true, "capability":"target.read",
            "data":{"textScope":"selection","textNextOffset":8,"values":[{"value":"synthetic-private-value"}],"texts":[
                {"rangeIndex":0,"text":"synthetic-private-document"},
                {"rangeIndex":2,"text":"synthetic-second-selection"}],"rangeValues":[{"value":-23.75}],
                "scrollValues":[{"horizontalPercent":37.625,"verticalViewSize":12.75}]},
            "evidence":{"textReadAttempted":true, "textObservation":"observed",
                "textReturnedChars":26, "textTruncated":true, "rangeValueReadAttempted":true,
                "rangeValueObservation":"observed", "dispatched":false}
        }).as_object().unwrap().clone();
        let receipt = workflow_step_receipt(0, "target.read", &read);
        let evidence = workflow_run_evidence("document-plan",
            JsonObject::from_iter([("0".into(), receipt)]));
        let text = serde_json::to_string(&evidence).unwrap();
        assert!(!text.contains("synthetic-private-document"));
        assert!(!text.contains("synthetic-second-selection"));
        assert!(!text.contains("texts"));
        assert!(!text.contains("rangeValues"));
        assert!(!text.contains("scrollValues"));
        assert!(!text.contains("37.625"));
        assert!(!text.contains("-23.75"));
        assert_eq!(evidence["stepReceipts"]["0"]["result"]["evidence"]["textTruncated"], true);
        let tool = crate::catalog::tool_by_name("workflow.run").unwrap();
        let data = json!({"steps":[{"index":0,"tool":"target.read","ok":true}],
            "targetReads":{"0":read["data"],"1":{"textObservation":"observed","texts":[{"text":""}]}}}).as_object().unwrap().clone();
        let result = runtime.run_idempotent_plan(&tool, 0, "document-key", "document-plan", false, || {
            crate::result::success(&tool, 0, data.clone(), evidence)
        });
        assert_eq!(result["ok"], true);
        assert_eq!(result["data"]["targetReads"]["0"], read["data"]);
        for level in ["summary", "standard", "debug"] {
            let view = crate::result::apply_evidence_level(result.clone(), Some(level), Some(&json!(1)));
            assert_eq!(view["outputBudget"]["status"], "over-budget");
            assert_eq!(view["summary"]["targetReads"]["0"]["textsCount"], 2);
            assert_eq!(view["summary"]["targetReads"]["1"]["textsCount"], 1);
            assert!(view["summary"]["targetReads"]["0"].get("textNextOffset").is_none());
            assert_eq!(view.get("data").is_some(), level != "summary");
            for section in ["summary", "evidence"] {
                let encoded = serde_json::to_string(&view[section]).unwrap();
                for sentinel in ["synthetic-private-document", "synthetic-second-selection", "synthetic-private-value", "-23.75", "37.625"] {
                    assert!(!encoded.contains(sentinel), "{level} {section}: {encoded}");
                }
            }
            if level != "summary" {
                assert_eq!(view["data"]["targetReads"]["0"], read["data"]);
            }
        }
        let replay = runtime.run_idempotent_plan(&tool, 0, "document-key", "document-plan", true, || panic!("replay read document"));
        assert_eq!(replay["ok"], true);
        assert!(replay["data"].get("targetReads").is_none());
        assert_eq!(replay["data"]["targetReadSummaries"]["0"]["readContentOmitted"], true);
        assert_eq!(replay["data"]["targetReadSummaries"]["0"]["textScope"], "selection");
        for result in [replay] {
            assert!(!serde_json::to_string(&result).unwrap().contains("synthetic-private-document"));
            assert!(!serde_json::to_string(&result).unwrap().contains("synthetic-second-selection"));
            assert!(!serde_json::to_string(&result).unwrap().contains("-23.75"));
            assert!(!serde_json::to_string(&result).unwrap().contains("37.625"));
        }
        let state = runtime.state.read().unwrap();
        let CachedPlan::Completed { record, .. } = state.cached_plans.get("workflow.run:document-key").unwrap() else { panic!("missing completion") };
        for key in ["values", "texts", "rangeValues", "scrollValues", "textNextOffset"] {
            assert!(record.data["targetReadSummaries"]["0"].get(key).is_none());
        }
        assert_eq!(workflow_replay_data("automation.step", &data), data);
        assert!(!serde_json::to_string(&record.data).unwrap().contains("synthetic-private-value"));
        assert!(!serde_json::to_string(&record.data).unwrap().contains("synthetic-private-document"));
        assert!(!serde_json::to_string(&record.data).unwrap().contains("synthetic-second-selection"));
        assert!(!serde_json::to_string(&record.data).unwrap().contains("-23.75"));
        assert!(!serde_json::to_string(&record.data).unwrap().contains("37.625"));
    }

    #[test]
    fn workflow_target_reads_bind_and_return_content_only_after_overall_success() {
        for outcome in ["success", "read-failure", "later-failure", "dispatch-failure"] {
            let dir = TestWorkflowRuntimeDirectory::new("workflow-target-read-output");
            let runtime = Runtime::new(crate::RuntimeEnv::from([
                ("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.path().display().to_string())]));
            let workflow = crate::catalog::tool_by_name("workflow.run").unwrap();
            let last_tool = if outcome == "dispatch-failure" { "action.interact" } else { "health" };
            let last = if last_tool == "health" { json!({"tool":last_tool}) } else {
                json!({"tool":last_tool,"targetFromStep":0,"arguments":{"action":"click"}})
            };
            let args = json!({"steps":[
                {"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":"fixture","query":{"automationId":"document"}}},
                {"tool":"target.read","targetFromStep":0,"arguments":{"includeText":true}},last]});
            let plan = build_workflow_plan_checked(args.as_object().unwrap()).unwrap();
            let mut reads = 0;
            let result = runtime.run_idempotent_plan(&workflow, 0, "target-read-output", &plan.current_plan_id, false, || {
                runtime.execute_workflow_plan_with(&workflow, 0, &plan.current_plan_id, plan.steps.clone(),
                    "target-read-output", "", |name, args| {
                        let tool = crate::catalog::tool_by_name(name).unwrap();
                        match name {
                            "target.resolve" => success(&tool, 0, json!({"targetId":"fixture-target"}).as_object().unwrap().clone(), JsonObject::new()),
                            "target.read" => {
                                reads += 1;
                                assert_eq!(args["targetId"], "fixture-target");
                                if outcome == "read-failure" {
                                    failure(&tool, 0, "provider_unavailable", "Fixture unavailable.", "Inspect fixture.", JsonObject::new(), false)
                                } else {
                                    success(&tool, 0, json!({"targetId":"fixture-target","textObservation":"observed",
                                        "texts":[{"text":"fixture-workflow-document-body"}],"textNextOffset":12}).as_object().unwrap().clone(),
                                        json!({"textObservation":"observed","dispatched":false}).as_object().unwrap().clone())
                                }
                            },
                            "health" | "action.interact" if outcome != "success" => failure(&tool, 0,
                                "provider_unavailable", "Fixture later failure.", "Inspect fixture.",
                                json!({"dispatched":outcome == "dispatch-failure"}).as_object().unwrap().clone(), false),
                            "health" => success(&tool, 0, JsonObject::new(), JsonObject::new()),
                            _ => panic!("Unexpected tool {name}"),
                        }
                    })
            });
            assert_eq!(reads, 1);
            assert_eq!(result["ok"], outcome == "success", "{result:?}");
            assert_eq!(result["evidence"]["auditRecorded"], true);
            let audit = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
            assert!(!audit.contains("fixture-workflow-document-body"));
            assert!(!serde_json::to_string(&result["evidence"]).unwrap().contains("fixture-workflow-document-body"));
            if outcome == "success" {
                assert_eq!(result["data"]["targetReads"]["1"]["texts"][0]["text"], "fixture-workflow-document-body");
                let replay = runtime.run_idempotent_plan(&workflow, 0, "target-read-output", &plan.current_plan_id, true, || panic!("Read repeated"));
                assert_eq!(replay["data"]["targetReadSummaries"]["1"]["readContentOmitted"], true);
                assert!(!serde_json::to_string(&replay).unwrap().contains("fixture-workflow-document-body"));
                assert!(replay["data"]["targetReadSummaries"]["1"].get("textNextOffset").is_none());
            } else {
                assert!(result.get("data").is_none());
                assert!(!serde_json::to_string(&result).unwrap().contains("fixture-workflow-document-body"));
                if outcome == "dispatch-failure" {
                    let replay = runtime.run_idempotent_plan(&workflow, 0, "target-read-output", &plan.current_plan_id, true, || panic!("Failed workflow repeated"));
                    assert_eq!(replay["ok"], false);
                    assert!(!serde_json::to_string(&replay).unwrap().contains("fixture-workflow-document-body"));
                    let state = runtime.state.read().unwrap();
                    let CachedPlan::FailedWorkflow { prior_failure, .. } = state.cached_plans.get("workflow.run:target-read-output").unwrap() else { panic!("Missing failed record") };
                    assert!(!serde_json::to_string(prior_failure).unwrap().contains("fixture-workflow-document-body"));
                }
            }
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
    fn automation_step_visual_numbers_are_checked_before_preview() {
        let runtime = Runtime::new(crate::RuntimeEnv::new());
        for (kind, field, invalid) in [
            (
                "image",
                "minScore",
                vec![json!("0.9"), Value::Null, json!(0.099), json!(1.001)],
            ),
            (
                "ocr",
                "occurrence",
                vec![json!("1"), Value::Null, json!(-1), json!(1.5)],
            ),
            (
                "text",
                "occurrence",
                vec![json!(true), json!(2.0_f64.powi(usize::BITS as i32))],
            ),
        ] {
            for value in invalid {
                let args = json!({
                    "dryRun": true,
                    "resolve": {"kind": kind, "query": {
                        "windowHandleHash": "not-a-window", "text": "Save", (field): value,
                    }},
                });
                let result = runtime.run_tool("automation.step", &args);
                assert_eq!(result["ok"], false, "{args}");
                assert_eq!(result["error"]["code"], "validation_failed");
                let evidence = &result["evidence"];
                assert_eq!(evidence["inputPath"], format!("$.resolve.query.{field}"));
                assert_eq!(evidence["stepsRun"], 0);
                assert_eq!(evidence["captureAttempted"], false);
                assert_eq!(evidence["dispatched"], false);
                assert!(evidence.get("resolveResult").is_none());
            }
        }
    }

    #[test]
    fn automation_step_forwards_observation_session_scope_to_target_resolution() {
        let runtime = Runtime::new(crate::RuntimeEnv::new());
        let started = runtime.run_tool(
            "observe.start",
            &json!({
                "windowHandleHash": "controlled-window",
                "includeWindowSummary": false
            }),
        );
        assert_eq!(started["ok"], json!(true), "{started:?}");
        let session_id = started["data"]["sessionId"].as_str().unwrap();

        let result = runtime.run_tool(
            "automation.step",
            &json!({
                "resolve": {
                    "kind": "point",
                    "sessionId": session_id,
                    "bounds": { "left": 1, "top": 2, "width": 1, "height": 1 }
                },
                "action": { "type": "preview" }
            }),
        );
        assert_eq!(result["ok"], json!(true), "{result:?}");
        assert_eq!(
            result["evidence"]["resolveResult"]["data"]["target"]["windowHandleHash"],
            json!("controlled-window")
        );
        assert_eq!(result["evidence"]["actionAttempted"], json!(true));
        assert_eq!(result["evidence"]["actionResult"]["evidence"]["previewOnly"], json!(true));
        assert_eq!(result["evidence"]["actionResult"]["evidence"]["dispatched"], json!(false));
    }

    #[test]
    fn automation_step_region_is_bound_to_the_plan_before_resolution_or_dispatch() {
        let runtime = Runtime::new(crate::RuntimeEnv::new());
        let region = json!({"left":1,"top":0,"width":2,"height":3});
        let mut args = point_plan();
        args["verify"] = json!({"screenshot":true,"region":region});
        for (resolve, flag, rect, path) in [
            (args["resolve"].clone(), true, region.clone(), "$.verify.region"),
            (json!({"kind":"dom"}), true, region.clone(), "$.verify.region"),
            (json!({"kind":"uia"}), false, region.clone(), "$.verify.region"),
            (json!({"kind":"uia"}), true, json!({"left":1,"top":0,"width":1.1,"height":3}), "$.verify.region.width"),
        ] {
            let mut blocked = args.clone();
            blocked["resolve"] = resolve;
            blocked["verify"] = json!({"screenshot":flag,"region":rect});
            let result = runtime.run_tool("automation.step", &blocked);
            assert_eq!(result["error"]["code"], "validation_failed");
            assert_eq!(result["evidence"]["inputPath"], path);
            for key in ["actionAttempted", "dispatched", "captureAttempted"] {
                assert_eq!(result["evidence"][key], false);
            }
            assert_eq!(result["evidence"]["stepsRun"], 0);
        }
        args["dryRun"] = json!(true);
        args["resolve"]["sessionId"] = json!("window-session");
        let preview = runtime.run_tool("automation.step", &args);
        assert_eq!(preview["data"]["plannedTools"], json!(["target.resolve", "target.preview", "screenshot.capture"]));
        args["expectedPlanId"] = preview["data"]["planId"].clone();
        args["verify"]["region"]["left"] = json!(1.0);
        let same = runtime.run_tool("automation.step", &args);
        assert_eq!(same["evidence"]["planDiff"]["status"], "matched");
        args["verify"]["region"]["left"] = json!(2);
        let changed = runtime.run_tool("automation.step", &args);
        assert_eq!(changed["evidence"]["planDiff"]["status"], "changed");
        assert_eq!(runtime.run_tool("automation.step", &point_plan())["ok"], true);
    }

    #[test]
    fn automation_step_ocr_region_validates_and_normalizes_before_resolution() {
        let runtime = Runtime::new(crate::RuntimeEnv::new());
        for kind in ["text", "ocr"] {
            let mut args = json!({"dryRun":true, "resolve":{"kind":kind, "query":{
                "windowHandleHash":"fixture", "text":"Save", "occurrence":1,
                "region":{"left":1, "top":2, "width":20, "height":10}
            }}});
            let baseline = runtime.run_tool("automation.step", &args);
            assert_eq!(baseline["ok"], true);
            args["expectedPlanId"] = baseline["data"]["planId"].clone();
            for (top, status) in [(2.0, "matched"), (3.0, "changed")] {
                args["resolve"]["query"]["region"]["top"] = json!(top);
                let plan = runtime.run_tool("automation.step", &args);
                assert_eq!(plan["evidence"]["planDiff"]["status"], status);
            }
            args["resolve"]["query"]["region"]["top"] = json!(-1);
            for preview in [true, false] {
                args["dryRun"] = json!(preview);
                let result = runtime.run_tool("automation.step", &args);
                assert_eq!(result["error"]["code"], "validation_failed");
                assert_eq!(result["evidence"]["inputPath"], "$.resolve.query.region.top");
                assert_eq!(result["evidence"]["stepsRun"], 0);
                assert_eq!(result["evidence"]["captureAttempted"], false);
            }
        }
    }

    #[test]
    fn automation_step_visual_plan_matches_equal_numbers_only() {
        let runtime = Runtime::new(crate::RuntimeEnv::new());
        for (kind, field, different) in [
            ("image", "minScore", json!(0.1)),
            ("ocr", "occurrence", json!(0)),
            ("text", "occurrence", json!(usize::MAX)),
        ] {
            let mut args = json!({"dryRun": true, "resolve": {"kind": kind, "query": {}}});
            assert_eq!(runtime.run_tool("automation.step", &args)["ok"], true);
            args["resolve"]["query"][field] = json!(1);
            let baseline = runtime.run_tool("automation.step", &args);
            assert_eq!(baseline["ok"], true);
            args["expectedPlanId"] = baseline["data"]["planId"].clone();
            args["resolve"]["query"][field] = json!(1.0);
            let matched = runtime.run_tool("automation.step", &args);
            assert_eq!(
                matched["evidence"]["planDiff"]["status"], "matched",
                "{kind}"
            );
            args["resolve"]["query"][field] = different;
            let changed = runtime.run_tool("automation.step", &args);
            assert_eq!(
                changed["evidence"]["planDiff"]["status"], "changed",
                "{kind}"
            );
        }
    }

    #[test]
    fn automation_step_requires_geometry_before_planning_and_allows_corrected_retry() {
        for (kind, extent) in [("point", 0), ("window-region", 1)] {
            let runtime = Runtime::new(crate::RuntimeEnv::new());
            let mut args = json!({
                "resolve": {"kind":kind, "guardBounds":{"left":0,"top":0,"width":8,"height":8}},
                "idempotencyKey":"geometry"
            });
            for dry_run in [true, false] {
                args["dryRun"] = json!(dry_run);
                let result = runtime.run_tool("automation.step", &args);
                assert_eq!(result["ok"], false, "{args}");
                assert_eq!(result["error"]["code"], "validation_failed");
                assert_eq!(result["evidence"]["inputPath"], "$.resolve.bounds");
                assert_eq!(result["evidence"]["stepsRun"], 0);
                assert_eq!(result["evidence"]["dispatched"], false);
                assert!(result["evidence"].get("resolveResult").is_none());
                assert!(result.get("data").and_then(|data| data.get("planId")).is_none());
                let state = runtime.state.read().unwrap();
                assert!(state.targets.is_empty());
                assert!(state.in_flight_plans.is_empty());
                assert!(state.cached_plans.is_empty());
            }
            args["resolve"]["bounds"] = json!({"left":1,"top":2,"width":extent,"height":extent});
            args["dryRun"] = json!(true);
            let plan = runtime.run_tool("automation.step", &args);
            assert_eq!(plan["ok"], true, "{args}");
            assert!(plan["data"]["planId"].is_string());
            args["expectedPlanId"] = plan["data"]["planId"].clone();
            args["dryRun"] = json!(false);
            let preview = runtime.run_tool("automation.step", &args);
            assert_eq!(preview["ok"], true, "{args}");
            assert_eq!(preview["evidence"]["stepsRun"], 2);
            assert_eq!(preview["evidence"]["resolveResult"]["evidence"]["dispatched"], false);
            assert_eq!(preview["evidence"]["actionResult"]["evidence"]["dispatched"], false);
            assert_eq!(runtime.state.read().unwrap().targets.len(), 1);
        }
    }

    #[test]
    fn automation_step_dry_run_compares_normalized_resolve_numbers() {
        let runtime = Runtime::new(crate::RuntimeEnv::new());
        let tool = crate::tool_by_name("automation.step").unwrap();
        let preview = |args: &Value| {
            runtime.automation_step(&tool, crate::now_ms(), args.as_object().unwrap())
        };
        let mut args = point_plan();
        args["dryRun"] = json!(true);
        args["resolve"]["timeoutMs"] = json!(800);
        args["resolve"]["guardBounds"] = json!({"left":0,"top":0,"width":20,"height":20});
        let baseline = preview(&args);
        assert_eq!(baseline["ok"], true);
        args["expectedPlanId"] = baseline["data"]["planId"].clone();
        args["resolve"]["timeoutMs"] = json!(800.0);
        args["resolve"]["bounds"]["left"] = json!(5.0);
        args["resolve"]["guardBounds"]["width"] = json!(20.0);
        let matched = preview(&args);
        assert_eq!(matched["evidence"]["planDiff"]["status"], "matched");
        assert_eq!(matched["data"]["planId"], args["expectedPlanId"]);

        for (path, value) in [
            ("/resolve/timeoutMs", json!(801)),
            ("/resolve/bounds/left", json!(5.25)),
            ("/resolve/guardBounds/width", json!(21)),
        ] {
            let mut changed = args.clone();
            *changed.pointer_mut(path).unwrap() = value;
            let result = preview(&changed);
            assert_eq!(result["error"]["code"], "validation_failed", "{path}");
            assert_eq!(result["evidence"]["planDiff"]["status"], "changed", "{path}");
        }
        assert!(runtime.state.read().unwrap().targets.is_empty());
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
            assert!(runtime.state.read().unwrap().cached_plans.is_empty());
        }
    }

    #[test]
    fn audit_query_distinguishes_missing_log_from_read_failure() {
        let dir = std::env::temp_dir().join(format!("wcm-audit-io-{}", crate::result::trace_id()));
        let mut env = crate::types::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY".to_string(), "1".to_string());
        env.insert(
            "WINDOWS_CONTROL_MCP_RUNTIME_DIR".to_string(),
            dir.display().to_string(),
        );
        let log = crate::audit::audit_log_path(&env);
        let runtime = Runtime::new(env);
        std::fs::create_dir(&dir).unwrap();
        let missing = runtime.run_tool("audit.query", &json!({}));
        std::fs::create_dir(&log).unwrap();
        let unreadable = runtime.run_tool("audit.query", &json!({}));
        std::fs::remove_dir(log).unwrap();
        std::fs::remove_dir(dir).unwrap();

        assert_eq!(missing["ok"], true);
        assert_eq!(missing["data"]["count"], 0);
        assert_eq!(unreadable["ok"], false);
        assert_eq!(unreadable["error"]["code"], "provider_unavailable");
        assert_eq!(unreadable["evidence"]["auditScanAttempted"], true);
        assert!(unreadable["evidence"].get("inputPath").is_none());
        assert!(unreadable.get("data").is_none());
    }

    #[test]
    #[cfg(any(windows, unix))]
    fn exec_nonzero_stops_the_workflow_and_blocks_duplicate_dispatch() {
        let dir = std::env::temp_dir().join(format!("wcm-exec-{}", crate::trace_id()));
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "system-auto".into());
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.display().to_string());
        let log = crate::audit::audit_log_path(&env);
        let runtime = Runtime::new(env);
        #[cfg(windows)]
        let args = json!({"argv": ["cmd.exe", "/D", "/C", "exit", "17"]});
        #[cfg(unix)]
        let args = json!({"argv": ["/bin/sh", "-c", "exit 17"]});
        let direct = runtime.run_tool("exec.run", &args);
        let mut plan = json!({
            "idempotencyKey": "exec-failure",
            "steps": [{"tool":"exec.run", "arguments":args}, {"tool":"health"}]
        });
        let first = runtime.run_tool("workflow.run", &plan);
        let again = runtime.run_tool("workflow.run", &plan);
        plan["steps"] = json!([{"tool":"health"}]);
        let changed = runtime.run_tool("workflow.run", &plan);
        let records = std::fs::read_to_string(&log).unwrap();
        std::fs::remove_file(log).unwrap();
        std::fs::remove_dir(dir).unwrap();

        assert_eq!(direct["data"]["exitCode"], 17);
        assert_eq!(direct["ok"], false);
        assert_eq!(direct["error"]["code"], "process_failed");
        assert_eq!(direct["error"]["recoverable"], false);
        assert_eq!(direct["evidence"]["dispatched"], true);
        assert_eq!(direct["evidence"]["auditRecorded"], true);
        assert_eq!(first["error"]["code"], "process_failed");
        assert_eq!(first["error"]["recoverable"], false);
        assert_eq!(first["evidence"]["stepsRun"], 1);
        let step = &first["evidence"]["stepReceipts"]["0"]["result"];
        assert_eq!(step["evidence"]["exitCode"], 17);
        assert_eq!(step["evidence"]["timedOut"], false);
        assert!(step.get("data").is_none());
        assert_eq!(again["ok"], false);
        assert_eq!(again["error"]["recoverable"], false);
        assert_eq!(again["evidence"]["stepsRun"], 0);
        assert_eq!(again["evidence"]["dispatched"], false);
        assert_eq!(again["evidence"]["degradedReason"], "prior_exec_dispatched");
        assert_eq!(again["evidence"]["sourceAuditId"], first["evidence"]["auditId"]);
        assert_eq!(changed["error"]["code"], "validation_failed");
        assert!(runtime.get_completed_idempotency_record("workflow.run:exec-failure").is_none());
        assert_eq!(records.lines().count(), 3);
        for line in records.lines() {
            let record: Value = serde_json::from_str(line).unwrap();
            assert_eq!(record["outcome"], "failure");
            if record["action"] == "exec.run" {
                assert_eq!(record["summary"]["exitCode"], 17);
                assert_eq!(record["summary"]["dispatched"], true);
            }
            assert!(!line.contains("argv"));
        }
    }

    #[test]
    #[cfg(any(windows, unix))]
    fn exec_retry_depends_on_dispatch_even_when_audit_is_unavailable() {
        let file = std::env::temp_dir().join(format!("wcm-exec-{}", crate::trace_id()));
        std::fs::File::create_new(&file).unwrap();
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "system-auto".into());
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), file.display().to_string());
        let runtime = Runtime::new(env);
        let missing = json!({"tool":"exec.run", "arguments":{"argv":[file.join("missing.exe")]}});
        let mut plan = json!({"idempotencyKey":"partial", "steps":[missing]});
        let spawn_error = runtime.run_tool("workflow.run", &plan);
        #[cfg(windows)]
        let argv = json!(["cmd.exe", "/D", "/C", "exit", "0"]);
        #[cfg(unix)]
        let argv = json!(["/bin/sh", "-c", "exit 0"]);
        plan["steps"] = json!([{"tool":"exec.run", "arguments":{"argv":argv}}, missing]);
        let failed = runtime.run_tool("workflow.run", &plan);
        let again = runtime.run_tool("workflow.run", &plan);
        std::fs::remove_file(file).unwrap();

        assert_eq!(spawn_error["error"]["code"], "provider_unavailable");
        assert_eq!(spawn_error["error"]["recoverable"], true);
        let spawn = &spawn_error["evidence"]["stepReceipts"]["0"]["result"]["evidence"];
        assert_eq!(spawn["processSpawnAttempted"], true);
        assert_eq!(spawn["dispatched"], false);
        assert_eq!(failed["error"]["code"], "provider_unavailable");
        assert_eq!(failed["error"]["recoverable"], false);
        assert_eq!(failed["evidence"]["stepsRun"], 2);
        let first = &failed["evidence"]["stepReceipts"]["0"]["result"];
        assert_eq!(first["ok"], true);
        assert_eq!(first["evidence"]["exitCode"], 0);
        assert_eq!(first["evidence"]["auditRecorded"], false);
        assert_eq!(first["evidence"]["dispatched"], true);
        assert_eq!(first["evidence"]["verified"], false);
        assert_eq!(again["error"]["code"], "observation_cancelled");
        assert_eq!(again["evidence"]["stepsRun"], 0);
        assert_eq!(again["evidence"]["priorFailure"]["failedStepIndex"], 1);
        assert_eq!(again["evidence"]["priorFailure"]["auditRecorded"], false);
        assert!(again["evidence"].get("sourceAuditId").is_none());
    }

    #[test]
    fn exec_owned_tree_requires_confirmed_cleanup_and_keeps_original_failure() {
        let dir = std::env::temp_dir().join(format!("wcm-exec-cleanup-{}", crate::trace_id()));
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.display().to_string());
        let log = crate::audit::audit_log_path(&env);
        let runtime = Runtime::new(env);
        let tool = crate::tool_by_name("exec.run").unwrap();
        for (timed_out, exit, completed, expected) in [
            (false, 0, json!(true), None),
            (false, 0, json!(false), Some("provider_unavailable")),
            (false, 0, Value::Null, Some("provider_unavailable")),
            (false, 17, json!(false), Some("process_failed")),
            (true, 0, json!(false), Some("timeout")),
        ] {
            let data = json!({"exitCode":exit,"timedOut":timed_out,"processScope":"owned_tree",
                "treeCleanupAttempted":true,"treeCleanupCompleted":completed,"remainingOwnedProcesses":null,
                "argv":["private-cleanup-argument"],"stdout":"private-cleanup-output"});
            let result = runtime.exec_receipt(&tool, crate::now_ms(), Ok(data.as_object().unwrap().clone()));
            assert_eq!(result["ok"], expected.is_none());
            if let Some(code) = expected { assert_eq!(result["error"]["code"], code); }
            for level in ["summary", "standard", "debug"] {
                let filtered = crate::result::apply_evidence_level(result.clone(), Some(level), None);
                assert_eq!(filtered["evidence"]["treeCleanupCompleted"], completed);
                assert_eq!(filtered["evidence"]["remainingOwnedProcesses"], Value::Null);
                assert_eq!(filtered["evidence"]["dispatched"], true);
            }
        }
        let records = std::fs::read_to_string(&log).unwrap();
        assert!(!records.contains("private-cleanup-"));
        std::fs::remove_file(log).unwrap(); std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn exec_timeout_and_wait_error_report_dispatch_without_recording_command_output() {
        let dir = std::env::temp_dir().join(format!("wcm-exec-{}", crate::trace_id()));
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.display().to_string());
        let log = crate::audit::audit_log_path(&env);
        let runtime = Runtime::new(env);
        let tool = crate::tool_by_name("exec.run").unwrap();
        let data = json!({"exitCode":0, "timedOut":true, "argv":["fixture-arg"],
                          "stdout":"fixture-out", "stderr":"fixture-err", "stderrTruncated":true});
        let timeout = runtime.exec_receipt(&tool, crate::now_ms(), Ok(data.as_object().unwrap().clone()));
        let wait = runtime.exec_receipt(&tool, crate::now_ms(), Err(ProcessError {
            code: "internal_error", message: "fixture-wait".into(), dispatched: true,
            diagnostics: JsonObject::new(),
        }));
        let records = std::fs::read_to_string(&log).unwrap();
        std::fs::remove_file(log).unwrap();
        std::fs::remove_dir(dir).unwrap();

        assert_eq!(timeout["error"]["code"], "timeout");
        assert_eq!(timeout["data"], data);
        assert_eq!(wait["error"]["code"], "internal_error");
        assert!(wait["evidence"].get("exitCode").is_none());
        for res in [timeout, wait] {
            assert_eq!(res["ok"], false);
            assert_eq!(res["error"]["recoverable"], false);
            assert_eq!(res["evidence"]["dispatched"], true);
            assert_eq!(res["evidence"]["verified"], false);
        }
        assert!(!records.contains("fixture-"));
        assert_eq!(records.lines().count(), 2);
        for line in records.lines() {
            let record: Value = serde_json::from_str(line).unwrap();
            assert_eq!(record["outcome"], "failure");
            assert_eq!(record["summary"]["dispatched"], true);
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
            (json!({ "since": "2026-02-30T00:00:00Z" }), "$.since"),
            (json!({ "since": "2026-05-30T00:00:00" }), "$.since"),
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
    fn maa_native_execution_stops_workflows_without_a_success_or_replay() {
        let dir = std::env::temp_dir().join(format!("wcm-maa-{}", crate::trace_id()));
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "system-auto".into());
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.display().to_string());
        let log = crate::audit::audit_log_path(&env);
        let runtime = Runtime::new(env);
        let request = json!({
            "pipeline": {"check": {"action": "DoNothing"}},
            "windowHandleHash": "0000000000000000", "dryRun": false, "execute": true
        });
        let direct = runtime.run_tool("maa.run", &request);
        let plan = json!({
            "idempotencyKey": "maa-run",
            "steps": [{"tool": "maa.run", "arguments": request}, {"tool": "health"}]
        });
        let first = runtime.run_tool("workflow.run", &plan);
        let again = runtime.run_tool("workflow.run", &plan);
        let records = std::fs::read_to_string(&log).unwrap();
        std::fs::remove_file(log).unwrap();
        std::fs::remove_dir(dir).unwrap();

        assert_eq!(direct["ok"], false);
        assert_eq!(direct["error"]["code"], "provider_unavailable");
        assert_eq!(direct["error"]["recoverable"], false);
        assert_eq!(direct["evidence"]["mode"], "native");
        for field in ["pipelineExecuted", "dispatched", "verified"] {
            assert_eq!(direct["evidence"][field], false, "{field}");
        }
        for result in [first, again] {
            assert_eq!(result["ok"], false);
            assert_eq!(result["error"]["code"], "provider_unavailable");
            assert_eq!(result["error"]["recoverable"], false);
            assert_eq!(result["evidence"]["stepsRun"], 1);
            assert_eq!(result["evidence"]["failedStepIndex"], 0);
            let step = &result["evidence"]["stepReceipts"]["0"]["result"];
            assert_eq!(step["evidence"]["pipelineExecuted"], false);
        }
        assert_eq!(records.lines().count(), 2);
        for line in records.lines() {
            let record: Value = serde_json::from_str(line).unwrap();
            assert_eq!(record["action"], "workflow.run");
            assert_eq!(record["outcome"], "failure");
        }
    }

    #[test]
    fn maa_admin_workflow_and_automation_verify_validate_before_side_effects_and_preserve_stage_scoping() {
        let temp_dir = TestWorkflowRuntimeDirectory::new("workflow-validation");
        let mut env = crate::types::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".to_string(), "system-auto".to_string());
        env.insert(
            "WINDOWS_CONTROL_MCP_RUNTIME_DIR".to_string(),
            temp_dir.path().display().to_string(),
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
        assert!(!temp_dir.path().join("admin-requests").exists());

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

        // Unsupported selectors must still be rejected before resolving.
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
        assert_eq!(verify_cap_fail["error"]["recoverable"], true);
        let ev = &verify_cap_fail["evidence"];
        assert_eq!(ev["failedStep"], json!("screenshot.capture"));
        assert_eq!(ev["resolveResult"]["ok"], json!(true));
        assert_eq!(ev["actionResult"]["ok"], json!(true));
        assert_eq!(ev["actionResult"]["evidence"]["dispatched"], json!(false));
        let guidance = verify_cap_fail["error"]["nextAction"].as_str().unwrap();
        assert!(guidance.contains("actionResult.evidence.dispatched"));
        assert!(!guidance.contains("dispatch already completed"));
        let receipt = workflow_step_receipt(0, "automation.step", &verify_cap_fail);
        let summary = summarize_evidence(Some(&receipt));
        assert_eq!(summary["result"]["error"]["nextAction"], guidance);
        assert_eq!(summary["result"]["evidence"]["actionResult"]["evidence"]["dispatched"], false);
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
            None,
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

    }
}
