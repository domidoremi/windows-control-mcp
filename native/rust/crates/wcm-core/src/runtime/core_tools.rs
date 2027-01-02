use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::SERVER_VERSION;
use crate::catalog::{
    DEFAULT_TOOL_NAMES, EXPLICIT_ENV_ONLY_TOOL_NAMES, HIDDEN_TOOL_NAMES, list_capability_states,
    is_trusted_full_auto, list_profile_gate_manifests, profile_gate_manifest,
    iter_visible_tools, resolve_automation_profile,
};
use crate::providers::{bounds_object, dom, isolation, maa, ocr, screenshot, uia, uia_events, vision, window};
use crate::result::{failure, now_ms, success, trace_id};
use crate::types::{JsonObject, ToolDefinition};

use super::{ObservationSession, Runtime, SessionStoreFailure};

const NATIVE_START_WINDOW_REQUIRED: &str =
    "observe.start(includeUiaEvents=true) requires windowHandleHash.";
const SNAPSHOT_CACHE_REQUIREMENTS: &str =
    "observe.snapshot.cachedOnly must be boolean and requires refresh=false and includeFrameDiff=false when true.";
const EVENTS_CACHE_REQUIREMENTS: &str =
    "observe.events.cachedOnly must be boolean and cannot be true with refresh=true.";
const SNAPSHOT_WAKE_REQUIREMENTS: &str =
    "observe.snapshot.minimizedStrategy must be report_only or background_wake. Background wake requires includeFrameDiff=true.";

/// Preserve runtime diagnostics when MCP or workflow preflight rejects a call first.
pub fn observation_schema_message(
    name: &str, issue: &crate::schema_validation::SchemaValidationIssue, root: &str,
) -> Option<String> {
    let message = match (name, issue.path.strip_prefix(root)?, issue.reason.as_str()) {
        ("target.preview", ".targetId", _) => super::target_tools::PREVIEW_TARGET_REQUIRED,
        ("target.preview", ".includeScreenshot", "const") => super::target_tools::PREVIEW_NO_CAPTURE,
        ("observe.snapshot" | "observe.events" | "observe.stop", ".sessionId", _) =>
            return Some(format!("{name} requires a non-empty string sessionId.")),
        ("observe.start", ".windowHandleHash", "required") => NATIVE_START_WINDOW_REQUIRED,
        ("observe.snapshot", ".cachedOnly", "const") => SNAPSHOT_CACHE_REQUIREMENTS,
        ("observe.events", ".cachedOnly", "const") => EVENTS_CACHE_REQUIREMENTS,
        ("observe.snapshot", ".minimizedStrategy", "const") => SNAPSHOT_WAKE_REQUIREMENTS,
        _ => return None,
    };
    Some(message.into())
}

const NATIVE_CLEANUP_CAPACITY_NEXT_ACTION: &str = concat!(
    "Stop an active UIA observation by its sessionId, or retry observe.stop for a known pending sessionId. ",
    "Use observe.list to recover retained session IDs. In-flight starts are not listed; wait for them to finish or for native cleanup to release capacity.",
);

fn add_native_cleanup_capacity_limit(payload: &mut JsonObject) {
    // Preserve the historical field for existing clients; the limit also
    // covers active leases and reservations, not just pending cleanups.
    payload.insert(
        "pendingNativeCleanupLimit".to_string(),
        json!(super::MAX_PENDING_NATIVE_CLEANUPS),
    );
    payload.insert(
        "nativeCleanupLeaseLimit".to_string(),
        json!(super::MAX_PENDING_NATIVE_CLEANUPS),
    );
}

pub(super) fn mark_observation_list(fields: &mut JsonObject) {
    fields.insert("cacheOnly".into(), json!(true));
    for key in ["liveReadAttempted", "nativeEventBufferDrained", "nativeCleanupAttempted", "ttlExtended",
        "captureAttempted", "dispatched", "verified"] {
        fields.insert(key.into(), json!(false));
    }
}

fn replay_observation_start_result(mut result: JsonObject, started_at: i64) -> JsonObject {
    result.insert("durationMs".to_string(), json!(now_ms().saturating_sub(started_at)));
    result.insert("traceId".to_string(), json!(trace_id()));
    if let Some(evidence) = result.get_mut("evidence").and_then(Value::as_object_mut) {
        evidence.insert("idempotentReplay".to_string(), json!(true));
    }
    result
}

fn observation_start_requires_key_retention(result: &JsonObject) -> bool {
    let Some(evidence) = result.get("evidence").and_then(Value::as_object) else {
        return false;
    };
    evidence.get("nativeCleanupRetryAvailable") != Some(&json!(true))
        && (evidence.get("registrationOutcomeUnconfirmed") == Some(&json!(true))
            || evidence.get("nativeCleanupPending") == Some(&json!(true)))
}

struct NativeDrain {
    subscription: uia_events::NativeSubscription,
    session_id: String,
    last_refreshed_at: i64,
    cursor: usize,
    window_summary_complete: bool,
}

impl NativeDrain {
    fn prepare(session: &ObservationSession) -> Option<Self> {
        Some(Self {
            subscription: session.native_uia.clone()?,
            session_id: session.id.clone(),
            last_refreshed_at: session.last_refreshed_at,
            cursor: session.cursor,
            window_summary_complete: session.window_summary_complete,
        })
    }
}

struct NativeWait {
    session_id: String,
    subscription: uia_events::NativeSubscription,
    window_hash: String,
    before: window::SessionSnapshot,
    minimized_before: Option<bool>,
    cursor: u64,
    fallback_ms: u64,
}

struct WaitPacer {
    interval_ms: u64,
    native: Option<NativeWait>,
    #[cfg(windows)]
    uia_samples: Option<JsonObject>,
    native_wakeups: u64,
    periodic_rechecks: u64,
    last_wake_reason: &'static str,
}

impl WaitPacer {
    fn polling(interval_ms: u64) -> Self {
        Self {
            interval_ms,
            native: None,
            #[cfg(windows)]
            uia_samples: None,
            native_wakeups: 0,
            periodic_rechecks: 0,
            last_wake_reason: "initial_read",
        }
    }

    fn begin_observation(&mut self) -> Result<(), crate::providers::ProviderError> {
        if let Some(native) = &mut self.native {
            // Sample before reading the condition so a receipt during that read is not lost.
            native.cursor = native.subscription.signal_cursor()?;
        }
        Ok(())
    }

    fn ensure_active(&self) -> Result<(), crate::providers::ProviderError> {
        if let Some(native) = &self.native {
            native.subscription.signal_cursor()?;
        }
        Ok(())
    }

    fn wait(&mut self, deadline: Instant) -> Result<bool, crate::providers::ProviderError> {
        let now = Instant::now();
        if now >= deadline {
            return Ok(false);
        }
        if let Some(native) = &mut self.native {
            let wake = native.subscription.wait_for_signal(
                native.cursor,
                now + Duration::from_millis(self.interval_ms),
                (now + Duration::from_millis(native.fallback_ms)).min(deadline),
            )?;
            native.cursor = wake.cursor;
            if Instant::now() >= deadline {
                self.last_wake_reason = "deadline";
                return Ok(false);
            }
            if wake.signaled {
                self.native_wakeups += 1;
                self.last_wake_reason = "native_signal";
            } else {
                self.periodic_rechecks += 1;
                self.last_wake_reason = "periodic_recheck";
            }
        } else {
            std::thread::sleep(Duration::from_millis(self.interval_ms).min(
                deadline.saturating_duration_since(now),
            ));
            if Instant::now() >= deadline {
                self.last_wake_reason = "deadline";
                return Ok(false);
            }
            self.periodic_rechecks += 1;
            self.last_wake_reason = "periodic_recheck";
        }
        Ok(true)
    }

    #[cfg(windows)]
    fn record_uia_sample(&mut self, observation: &Result<JsonObject, crate::providers::ProviderError>) {
        let current = match observation {
            Ok(payload) => payload,
            Err(err) => &err.payload,
        };
        // Keep only the session summary, even if the next event wait fails before a read.
        let mut summary = JsonObject::new();
        retain_wait_session_samples(self.uia_samples.as_ref(), current, &mut summary);
        self.uia_samples = Some(summary);
    }

    fn attach(&self, result: &mut JsonObject) {
        let native_after = self.native.as_ref().map(|native| (
            window::SessionSnapshot::capture(),
            crate::providers::action_evidence::minimized_state(Some(&native.window_hash)),
            json!(native.subscription.status()),
        ));
        for key in ["data", "evidence"] {
            if let Some(payload) = result.get_mut(key).and_then(Value::as_object_mut) {
                payload.insert("waitRoute".to_string(), json!(if self.native.is_some() {
                    "uia-native-events-with-periodic-recheck"
                } else { "interval-polling" }));
                payload.insert("nativeEventWakeups".to_string(), json!(self.native_wakeups));
                payload.insert("periodicRechecks".to_string(), json!(self.periodic_rechecks));
                payload.insert("lastWakeReason".to_string(), json!(self.last_wake_reason));
                payload.insert("intervalMs".to_string(), json!(self.interval_ms));
                #[cfg(windows)]
                if let Some(samples) = &self.uia_samples {
                    for (key, value) in samples {
                        if (key == "degradedReason" && payload.contains_key(key))
                            || (key == "backgroundSafe" && payload.get(key).is_some_and(|safe| safe != true))
                        {
                            continue;
                        }
                        payload.insert(key.clone(), value.clone());
                    }
                }
                if let Some(native) = &self.native
                    && let Some((after, minimized_after, status)) = &native_after
                {
                    let provider_safe = payload.get("backgroundSafe").and_then(Value::as_bool).unwrap_or(true);
                    payload.insert("sessionId".to_string(), json!(native.session_id));
                    payload.insert("eventFallbackMs".to_string(), json!(native.fallback_ms));
                    if payload.get("nativeUiaEvents").is_some_and(|original| original != status) {
                        payload.insert("nativeUiaEventsAfterWait".to_string(), status.clone());
                    }
                    payload.entry("nativeUiaEvents".to_string()).or_insert_with(|| status.clone());
                    payload.insert("nativeEventsConsumed".to_string(), json!(false));
                    crate::providers::action_evidence::retain_provider_observation(
                        payload, after.observation_since(native.before), native.minimized_before, *minimized_after,
                    );
                    crate::providers::action_evidence::attach_session(
                        payload, native.before, *after, native.minimized_before, *minimized_after,
                    );
                    if !provider_safe {
                        payload.insert("backgroundSafe".to_string(), json!(false));
                    }
                }
            }
        }
    }
}

struct WaitCondition<'a> {
    condition: &'a str,
    expected_toggle_state: &'a str,
    expected_expansion_state: &'a str,
    expected_value: &'a str,
    range_bounds: Value,
    query: JsonObject,
    frame_region: Option<screenshot::CaptureRegion>,
    timeout_ms: u64,
    min_change_ratio: f64,
    channel_threshold: u8,
}

pub(super) const WAIT_INTERVAL_MS: u64 = 200;
pub(super) const WAIT_EVENT_FALLBACK_MS: u64 = 2000;

pub(super) fn frame_wait_region(query: &JsonObject) -> Result<Option<screenshot::CaptureRegion>, String> {
    let path = "$.query.region";
    let Some(value) = query.get("region") else { return Ok(None) };
    let region = screenshot::CaptureRegion::parse(value, path)?;
    if region.left.checked_add(region.width).is_none() || region.top.checked_add(region.height).is_none() {
        return Err(path.to_owned());
    }
    Ok(Some(region))
}

pub(super) fn native_wait_condition(condition: &str) -> bool {
    matches!(condition, "uia_present" | "uia_absent" | "uia_toggle_state" | "uia_expansion_state" | "uia_range_value" | "uia_value_equals") || boolean_wait_state(condition).is_some()
}

fn boolean_wait_state(condition: &str) -> Option<(uia::StateProperty, bool)> {
    match condition {
        "uia_enabled" | "uia_disabled" => Some((uia::StateProperty::Enabled, condition == "uia_enabled")),
        "uia_onscreen" | "uia_offscreen" => Some((uia::StateProperty::Offscreen, condition == "uia_offscreen")),
        "uia_selected" | "uia_unselected" => Some((uia::StateProperty::Selected, condition == "uia_selected")),
        _ => None,
    }
}

impl Runtime {
    pub(super) fn health(&self, tool: &ToolDefinition, started_at: i64) -> JsonObject {
        let visible: Vec<&str> = iter_visible_tools(&self.env).map(|t| t.name).collect();
        let profile = resolve_automation_profile(&self.env);
        let mut data = JsonObject::new();
        data.insert("name".to_string(), json!("windows-control-mcp"));
        data.insert("version".to_string(), json!(SERVER_VERSION));
        data.insert("nativeRuntime".to_string(), json!("rust"));
        data.insert("pid".to_string(), json!(std::process::id()));
        data.insert("platform".to_string(), json!(std::env::consts::OS));
        data.insert("arch".to_string(), json!(std::env::consts::ARCH));
        data.insert("defaultTools".to_string(), json!(DEFAULT_TOOL_NAMES));
        data.insert("visibleTools".to_string(), json!(visible));
        data.insert("hiddenTools".to_string(), json!(HIDDEN_TOOL_NAMES));
        data.insert(
            "trustedFullAuto".to_string(),
            json!(is_trusted_full_auto(&self.env)),
        );
        data.insert("automationProfile".to_string(), json!(profile));
        data.insert("agentAutoStart".to_string(), json!(false));
        data.insert("heavyProvidersStarted".to_string(), native_uia_worker_started());
        data.insert("heavyProvidersAutoStarted".to_string(), json!(false));

        let cwd = std::env::current_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let mut evidence = JsonObject::new();
        evidence.insert("cwd".to_string(), json!(cwd));
        evidence.insert("automationProfile".to_string(), json!(profile));
        evidence.insert("nativeRuntime".to_string(), json!("rust"));
        evidence.insert(
            "policy".to_string(),
            json!("Native Rust adapter does not auto-start the agent or native providers."),
        );
        success(tool, started_at, data, evidence)
    }

    pub(super) fn capabilities(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        let include_hidden = match args.get("includeHidden") {
            None => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => {
                let mut res = self.validation_failure(
                    tool,
                    started_at,
                    "capabilities.list.includeHidden must be a boolean.",
                );
                if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                    ev.insert("inputPath".to_string(), json!("$.includeHidden"));
                    ev.insert("dispatched".to_string(), json!(false));
                    ev.insert("verified".to_string(), json!(false));
                }
                return res;
            }
        };
        let mut visible_tools: Vec<&str> = Vec::new();
        let mut enabled_optional_tools: Vec<&str> = Vec::new();
        for item in iter_visible_tools(&self.env) {
            visible_tools.push(item.name);
            if !item.default_visible {
                enabled_optional_tools.push(item.name);
            }
        }
        let tools: Vec<&str> = if include_hidden {
            let mut seen = HashSet::new();
            let mut all = Vec::new();
            for &name in DEFAULT_TOOL_NAMES
                .iter()
                .chain(HIDDEN_TOOL_NAMES.iter())
                .chain(visible_tools.iter())
            {
                if seen.insert(name) {
                    all.push(name);
                }
            }
            all
        } else {
            visible_tools.clone()
        };

        let hidden_for_response: Vec<&str> = if include_hidden {
            HIDDEN_TOOL_NAMES.to_vec()
        } else {
            Vec::new()
        };

        let profile = resolve_automation_profile(&self.env);
        let active_manifest = profile_gate_manifest(profile);
        let mut policy_manifest = JsonObject::new();
        policy_manifest.insert("activeProfile".to_string(), json!(profile));
        policy_manifest.insert(
            "trustedFullAuto".to_string(),
            json!(is_trusted_full_auto(&self.env)),
        );
        policy_manifest.insert("visibleToolCount".to_string(), json!(visible_tools.len()));
        policy_manifest.insert(
            "enabledOptionalTools".to_string(),
            json!(enabled_optional_tools),
        );
        policy_manifest.insert(
            "explicitEnvOnlyTools".to_string(),
            json!(EXPLICIT_ENV_ONLY_TOOL_NAMES),
        );
        policy_manifest.insert("activeProfileGate".to_string(), Value::Object(active_manifest));
        policy_manifest.insert(
            "profiles".to_string(),
            Value::Array(
                list_profile_gate_manifests()
                    .into_iter()
                    .map(Value::Object)
                    .collect(),
            ),
        );

        let mut data = JsonObject::new();
        data.insert("tools".to_string(), json!(tools));
        data.insert("defaultTools".to_string(), json!(DEFAULT_TOOL_NAMES));
        data.insert("hiddenTools".to_string(), json!(hidden_for_response));
        if include_hidden {
            data.insert("optionalTools".into(), Value::Object(crate::catalog::optional_tool_states(&self.env)));
        }
        data.insert(
            "capabilities".to_string(),
            Value::Array(
                list_capability_states(&self.env)
                    .into_iter()
                    .map(Value::Object)
                    .collect(),
            ),
        );
        data.insert("policyManifest".to_string(), Value::Object(policy_manifest));
        data.insert(
            "frameworkCapabilityMatrix".to_string(),
            Value::Object(isolation::full_capability_matrix()),
        );

        let mut evidence = JsonObject::new();
        evidence.insert(
            "trustedFullAuto".to_string(),
            json!(is_trusted_full_auto(&self.env)),
        );
        evidence.insert("automationProfile".to_string(), json!(profile));
        evidence.insert(
            "enabledOptionalTools".to_string(),
            json!(enabled_optional_tools),
        );
        evidence.insert("nativeRuntime".to_string(), json!("rust"));
        evidence.insert("heavyProvidersStarted".to_string(), native_uia_worker_started());
        evidence.insert("heavyProvidersAutoStarted".to_string(), json!(false));

        success(tool, started_at, data, evidence)
    }

    pub(super) fn provider_health(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let mut requested = Vec::new();
        if let Some(providers_val) = args.get("providers") {
            let Some(items) = providers_val.as_array() else {
                let mut res = self.validation_failure(
                    tool,
                    started_at,
                    "provider.health.providers must be an array of strings.",
                );
                if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                    ev.insert("inputPath".to_string(), json!("$.providers"));
                    ev.insert("dispatched".to_string(), json!(false));
                    ev.insert("verified".to_string(), json!(false));
                }
                return res;
            };
            for (idx, item) in items.iter().enumerate() {
                let Some(name) = item.as_str() else {
                    let mut res = self.validation_failure(
                        tool,
                        started_at,
                        "provider.health.providers items must be strings.",
                    );
                    if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                        ev.insert("inputPath".to_string(), json!(format!("$.providers[{idx}]")));
                        ev.insert("dispatched".to_string(), json!(false));
                        ev.insert("verified".to_string(), json!(false));
                    }
                    return res;
                };
                requested.push(name);
            }
        }

        let mut providers = JsonObject::new();
        let all_statuses = [
            ("core", "available"),
            ("windows-rust", if cfg!(windows) { "available" } else { "unavailable" }),
            ("uia", if cfg!(windows) { "available" } else { "unavailable" }),
            (
                "dom",
                if dom::cdp_endpoint(&self.env).is_some() {
                    "configured"
                } else {
                    "unconfigured"
                },
            ),
            ("maa", if maa::maa_mode(&self.env) == "mock" { "mock" } else if cfg!(windows) { "available" } else { "unavailable" }),
            ("agent", if self.agent_hosted { "running" } else { "unknown" }),
        ];
        for (provider_name, status) in all_statuses {
            if requested.is_empty() || requested.contains(&provider_name) {
                providers.insert(
                    provider_name.to_string(),
                    json!({
                        "provider": provider_name,
                        "status": status,
                        "nativeRuntime": "rust",
                    }),
                );
            }
        }

        // Standalone runtimes do not probe or start an external Agent.
        if let Some(agent) = providers.get_mut("agent") {
            agent["hostedByCurrentProcess"] = json!(self.agent_hosted);
            if self.agent_hosted {
                agent["pid"] = json!(std::process::id());
            }
        }

        let mut data = JsonObject::new();
        // A capability's provider may not have a health entry. Keep any matched statuses.
        let mut unmatched = requested.iter().enumerate()
            .filter_map(|(index, name)| (!providers.contains_key(*name)).then_some(index))
            .peekable();
        let first_unmatched = unmatched.peek().copied();
        data.insert("unmatchedProviderCount".to_string(), json!(unmatched.count()));
        data.insert("providers".to_string(), Value::Object(providers));
        if requested.is_empty() || requested.contains(&"uia") {
            data.insert("nativeUiaEvents".to_string(), json!(uia_events::registry_status()));
        }
        let mut evidence = JsonObject::new();
        evidence.insert("requested".to_string(), json!(requested));
        evidence.insert("nativeRuntime".to_string(), json!("rust"));
        let mut result = success(tool, started_at, data, evidence);
        if let Some(index) = first_unmatched {
            let names = all_statuses.map(|(name, _)| name).join(", ");
            result.insert("warnings".to_string(), json!([format!(
                "No health entry for $.providers[{index}]. Supported names (case-sensitive): {names}."
            )]));
        }
        result
    }

    pub(super) fn observe_list(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        let mut evidence = JsonObject::new();
        mark_observation_list(&mut evidence);
        evidence.insert("sessionRegistryRead".into(), json!(false));
        if let Some(issue) = crate::schema_validation::validate_against_schema(
            &Value::Object(args.clone()), &tool.input_schema, "$",
        ) {
            evidence.insert("inputPath".into(), json!(issue.path));
            return failure(tool, started_at, "validation_failed", "Invalid observation list arguments.",
                "Check offset and limit against the tool schema.", evidence, false);
        }
        let offset = args.get("offset").and_then(Value::as_f64).unwrap_or(0.0) as usize;
        let limit = args.get("limit").and_then(Value::as_f64).unwrap_or(20.0) as usize;
        let snapshot_at;
        let mut entries = BTreeMap::new();
        {
            let state = match self.state.read() {
                Ok(state) => state,
                Err(_) => return failure(tool, started_at, "provider_unavailable",
                    "Observation session storage is unavailable.", "Restart the runtime before listing sessions.", evidence, false),
            };
            // Copy only bounded metadata. Never clone event, hint or screenshot buffers.
            snapshot_at = now_ms();
            for (id, session) in &state.sessions {
                entries.insert(id.clone(), json!({
                    "state": if session.expires_at > snapshot_at { "unexpired" } else { "expired" },
                    "expiresAt":session.expires_at, "nativeSubscriptionRetained":session.native_uia.is_some(),
                }));
            }
            for (id, pending) in &state.pending_native_cleanup {
                entries.insert(id.clone(), json!({
                    "state":"cleanup_retained", "expiresAt":pending.expires_at, "nativeSubscriptionRetained":true,
                }));
            }
        }
        evidence.insert("sessionRegistryRead".into(), json!(true));
        let total = entries.len();
        let sessions: JsonObject = entries.into_iter().skip(offset).take(limit).collect();
        let next = offset + sessions.len();
        let mut data = JsonObject::new();
        data.insert("snapshotAt".into(), json!(snapshot_at));
        data.insert("total".into(), json!(total));
        data.insert("count".into(), json!(sessions.len()));
        data.insert("offset".into(), json!(offset));
        data.insert("limitedTo".into(), json!(limit));
        data.insert("truncated".into(), json!(next < total));
        if next < total { data.insert("nextOffset".into(), json!(next)); }
        // Object keys preserve full IDs in default summaries, not only a row count.
        data.insert("sessions".into(), json!(sessions));
        mark_observation_list(&mut data);
        success(tool, started_at, data, evidence)
    }

    pub(super) fn observe_start(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        let ttl_ms = match args.get("ttlMs") {
            None => 300_000,
            Some(value) => {
                let ttl = value.as_f64().filter(|number| {
                    number.is_finite() && number.fract() == 0.0
                        && (1_000.0..=1_800_000.0).contains(number)
                });
                let Some(ttl) = ttl else {
                    return self.observe_start_validation_failure(
                        tool,
                        started_at,
                        "$.ttlMs",
                        "observe.start.ttlMs must be an integer between 1000 and 1800000.",
                    );
                };
                ttl as i64
            }
        };
        let include_window_summary = match args.get("includeWindowSummary") {
            None => true,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => {
                return self.observe_start_validation_failure(
                    tool,
                    started_at,
                    "$.includeWindowSummary",
                    "observe.start.includeWindowSummary must be a boolean.",
                );
            }
        };
        let include_uia_events = match args.get("includeUiaEvents") {
            None => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => {
                return self.observe_start_validation_failure(
                    tool,
                    started_at,
                    "$.includeUiaEvents",
                    "observe.start.includeUiaEvents must be a boolean.",
                );
            }
        };
        let mut hints = match args.get("hints") {
            None => JsonObject::new(),
            Some(Value::Object(obj)) => obj.clone(),
            Some(_) => {
                return self.observe_start_validation_failure(
                    tool,
                    started_at,
                    "$.hints",
                    "observe.start.hints must be an object.",
                );
            }
        };
        let direct_hash = match args.get("windowHandleHash") {
            None => None,
            Some(Value::String(raw)) if !raw.trim().is_empty() => Some(raw.trim().to_string()),
            Some(_) => {
                return self.observe_start_validation_failure(
                    tool,
                    started_at,
                    "$.windowHandleHash",
                    "observe.start.windowHandleHash must be a non-empty string when provided.",
                );
            }
        };
        let hint_hash = match hints.get("windowHandleHash") {
            None => None,
            Some(Value::String(raw)) if !raw.trim().is_empty() => Some(raw.trim().to_string()),
            Some(_) => {
                return self.observe_start_validation_failure(
                    tool,
                    started_at,
                    "$.hints.windowHandleHash",
                    "observe.start.hints.windowHandleHash must be a non-empty string when provided.",
                );
            }
        };
        let uia_hash = direct_hash.or(hint_hash);
        if include_uia_events && uia_hash.is_none() {
            return self.observe_start_validation_failure(
                tool,
                started_at,
                "$.windowHandleHash",
                NATIVE_START_WINDOW_REQUIRED,
            );
        }
        if let Some(hash) = &uia_hash {
            hints.insert("windowHandleHash".to_string(), json!(hash));
        }
        let request_key = match args.get("requestKey") {
            None => None,
            Some(Value::String(raw)) if !raw.trim().is_empty() && raw.chars().count() <= 128 => {
                Some(raw.trim().to_string())
            }
            Some(_) => {
                return self.observe_start_validation_failure(
                    tool,
                    started_at,
                    "$.requestKey",
                    "observe.start.requestKey must be a non-empty string of at most 128 characters when provided.",
                );
            }
        };
        let now = now_ms();
        let session_id = format!("obs_{}", trace_id());
        let expires_at = now.saturating_add(ttl_ms);
        let mut start_reservation = if let Some(request_key) = request_key {
            let mut fingerprint = JsonObject::new();
            fingerprint.insert("ttlMs".to_string(), json!(ttl_ms));
            fingerprint.insert("includeWindowSummary".to_string(), json!(include_window_summary));
            fingerprint.insert("includeUiaEvents".to_string(), json!(include_uia_events));
            fingerprint.insert("hints".to_string(), Value::Object(hints.clone()));
            match self.reserve_observation_start(request_key, fingerprint, session_id.clone(), expires_at) {
                super::ObservationStartAdmission::Reserved(reservation) => Some(reservation),
                super::ObservationStartAdmission::Replay(result) => {
                    return replay_observation_start_result(result, started_at);
                }
                super::ObservationStartAdmission::InProgress => {
                    let mut evidence = JsonObject::new();
                    evidence.insert("requestInProgress".to_string(), json!(true));
                    evidence.insert("dispatched".to_string(), json!(false));
                    evidence.insert("verified".to_string(), json!(false));
                    return failure(
                        tool,
                        started_at,
                        "idempotency_in_progress",
                        "An observe.start call with this requestKey and parameters is still in progress.",
                        "Wait for it to finish, then retry observe.start with the same requestKey and parameters.",
                        evidence,
                        true,
                    );
                }
                super::ObservationStartAdmission::Conflict => {
                    let mut evidence = JsonObject::new();
                    evidence.insert("idempotencyKeyConflict".to_string(), json!(true));
                    evidence.insert("dispatched".to_string(), json!(false));
                    evidence.insert("verified".to_string(), json!(false));
                    return failure(
                        tool,
                        started_at,
                        "validation_failed",
                        "This observe.start requestKey is already bound to different parameters.",
                        "Use a new requestKey for different parameters or repeat the original request.",
                        evidence,
                        false,
                    );
                }
                super::ObservationStartAdmission::Capacity => {
                    let mut evidence = JsonObject::new();
                    evidence.insert("degradedReason".to_string(), json!("observation_start_idempotency_capacity_exhausted"));
                    evidence.insert("requestKeyCapacity".to_string(), json!(super::MAX_OBSERVATION_START_REQUEST_KEYS));
                    evidence.insert("sessionStored".to_string(), json!(false));
                    evidence.insert("dispatched".to_string(), json!(false));
                    evidence.insert("verified".to_string(), json!(false));
                    return failure(
                        tool,
                        started_at,
                        "provider_unavailable",
                        "Observation start request-key capacity is exhausted.",
                        "Wait for keyed sessions or pending native cleanup to expire or finish before retrying.",
                        evidence,
                        true,
                    );
                }
                super::ObservationStartAdmission::Unavailable => {
                    let mut evidence = JsonObject::new();
                    evidence.insert("degradedReason".to_string(), json!("observation_storage_unavailable"));
                    evidence.insert("sessionStored".to_string(), json!(false));
                    evidence.insert("dispatched".to_string(), json!(false));
                    evidence.insert("verified".to_string(), json!(false));
                    return failure(
                        tool,
                        started_at,
                        "provider_unavailable",
                        "Observation session storage is unavailable.",
                        "Restart the runtime before retrying observe.start; this runtime cannot access observation storage.",
                        evidence,
                        true,
                    );
                }
            }
        } else {
            None
        };
        let mut cleanup_reservation = if include_uia_events {
            match self.reserve_observation_cleanup() {
                Ok(Some(reservation)) => Some(reservation),
                Ok(None) => {
                    let mut error = crate::providers::ProviderError::unavailable(
                        "Native UIA cleanup retry capacity is exhausted.",
                    );
                    error.payload.insert(
                        "degradedReason".to_string(),
                        json!("native_cleanup_retry_capacity_exhausted"),
                    );
                    add_native_cleanup_capacity_limit(&mut error.payload);
                    error.payload.insert("sessionStored".to_string(), json!(false));
                    error.payload.insert(
                        "nativeUiaSubscriptionAttempted".to_string(),
                        json!(false),
                    );
                    error.payload.insert("dispatched".to_string(), json!(false));
                    error.payload.insert("verified".to_string(), json!(false));
                    let result = self.windows_provider_failure(
                        tool,
                        started_at,
                        &error,
                        NATIVE_CLEANUP_CAPACITY_NEXT_ACTION,
                    );
                    if let Some(reservation) = start_reservation.as_mut() {
                        reservation.finish(result.clone(), false);
                    }
                    return result;
                }
                Err(super::NativeCleanupReservationError::StateUnavailable) => {
                    let mut error = crate::providers::ProviderError::unavailable(
                        "Observation session storage is unavailable.",
                    );
                    error.payload.insert(
                        "degradedReason".to_string(),
                        json!("observation_storage_unavailable"),
                    );
                    error.payload.insert("sessionStored".to_string(), json!(false));
                    error.payload.insert(
                        "nativeUiaSubscriptionAttempted".to_string(),
                        json!(false),
                    );
                    error.payload.insert("dispatched".to_string(), json!(false));
                    error.payload.insert("verified".to_string(), json!(false));
                    let result = self.windows_provider_failure(
                        tool,
                        started_at,
                        &error,
                        "Restart the runtime before retrying observe.start; this runtime cannot access observation storage.",
                    );
                    if let Some(reservation) = start_reservation.as_mut() {
                        reservation.finish(result.clone(), false);
                    }
                    return result;
                }
            }
        } else {
            None
        };
        let before_session = window::SessionSnapshot::capture();
        let minimized_before = if include_uia_events {
            crate::providers::action_evidence::minimized_state(uia_hash.as_deref())
        } else { None };
        let initial_summary = if include_window_summary {
            match collect_lightweight_window_summary(64) {
                Ok(summary) => summary,
                Err(mut error) => {
                    mark_summary_failure(&mut error.payload);
                    error.payload.insert("sessionStored".into(), json!(false));
                    error.payload.insert("nativeUiaSubscriptionAttempted".into(), json!(false));
                    let minimized_after = if include_uia_events {
                        crate::providers::action_evidence::minimized_state(uia_hash.as_deref())
                    } else { None };
                    crate::providers::action_evidence::attach_session(
                        &mut error.payload, before_session, window::SessionSnapshot::capture(),
                        minimized_before, minimized_after,
                    );
                    let result = self.windows_provider_failure(
                        tool, started_at, &error,
                        "Inspect the window enumeration diagnostics. No observation session was created.",
                    );
                    if let Some(reservation) = start_reservation.as_mut() {
                        reservation.finish(result.clone(), false);
                    }
                    return result;
                }
            }
        } else {
            WindowSummary { windows: Vec::new(), complete: false }
        };
        let active_hash = current_active_window_hash();
        let observed_at = Instant::now();
        let sampled_at = now_ms();
        let initial_windows = initial_summary.windows;
        let native_uia = match uia_hash.as_deref().filter(|_| include_uia_events) {
            Some(hash) => {
                let remaining_ttl = expires_at.saturating_sub(now_ms()).max(0) as u64;
                match uia_events::subscribe(
                    &session_id,
                    hash,
                    Duration::from_millis(remaining_ttl),
                ) {
                    Ok(subscription) => Some(subscription),
                    Err(failure) => {
                        let mut error = self.failed_observation_subscription(
                            failure,
                            &session_id,
                            expires_at,
                            cleanup_reservation.as_mut(),
                        );
                        crate::providers::action_evidence::attach_session(
                            &mut error.payload, before_session, window::SessionSnapshot::capture(),
                            minimized_before, crate::providers::action_evidence::minimized_state(Some(hash)),
                        );
                        let attempted = error.payload.entry("nativeUiaSubscriptionAttempted").or_insert(json!(true)) == &json!(true);
                        error.payload.insert("route".to_string(), json!(if attempted { "uia-native-events" } else { "none" }));
                        error.payload.insert("sessionStored".into(), json!(false));
                        error.payload.insert("expiresAt".into(), json!(expires_at));
                        error.payload.insert("windowEnumerationAttempted".into(), json!(include_window_summary));
                        screenshot::mark_capture_not_attempted(&mut error.payload);
                        error.payload.insert("dispatched".into(), json!(false));
                        error.payload.insert("fallbackAttempted".to_string(), json!(false));
                        error.payload.insert("verified".to_string(), json!(false));
                        let result = self.windows_provider_failure(
                            tool, started_at, &error,
                            if error.payload.get("nativeCleanupRetryAvailable") == Some(&json!(true)) {
                                "Retry observe.stop with this sessionId to acknowledge native handler removal."
                            } else if error.code == "timeout" {
                                "Inspect any native cleanup diagnostics and retry observe.start with a longer ttlMs."
                            } else {
                                "Inspect native UIA diagnostics or explicitly retry request-driven observation; no session was created."
                            },
                        );
                        if let Some(reservation) = start_reservation.as_mut() {
                            let retain_until_expiry = observation_start_requires_key_retention(&result);
                            reservation.finish(result.clone(), retain_until_expiry);
                        }
                        return result;
                    }
                }
            }
            None => None,
        };
        let native_status = native_uia.as_ref().map(uia_events::NativeSubscription::status);
        let mut session = ObservationSession {
            id: session_id.clone(),
            created_at: now,
            last_refreshed_at: sampled_at,
            expires_at,
            cursor: 0,
            dropped_events: 0,
            events: Vec::new(),
            hints,
            window_summary: initial_windows.clone(),
            window_summary_complete: initial_summary.complete,
            last_window_observed_at: include_window_summary.then_some(observed_at),
            active_window_hash: active_hash.clone(),
            last_frame_hash: None,
            last_frame_window_hash: None,
            last_frame_route: None,
            #[cfg(windows)]
            last_frame_identity: None,
            last_frame_composed_100ns: None,
            last_frame_observed_at: None,
            screenshots_started: 0,
            capture_attempts: 0,
            capture_attempts_unknown: 0,
            native_uia,
        };
        let mut start_ev = JsonObject::new();
        start_ev.insert("type".to_string(), json!("session_started"));
        start_ev.insert("timestampMs".to_string(), json!(now));
        start_ev.insert("windowCount".to_string(), json!(initial_windows.len()));
        start_ev.insert("windowSummaryComplete".to_string(), json!(initial_summary.complete));
        if let Some(ref ah) = active_hash {
            start_ev.insert("activeWindowHash".to_string(), json!(ah));
        }
        session.push_event(start_ev);
        if let Err(failure) = self
            .store_session_with_reservation(session, cleanup_reservation.as_mut())
        {
            let result = self.observation_store_failure(
                tool,
                started_at,
                failure,
                before_session,
                minimized_before,
                cleanup_reservation.as_mut(),
            );
            if let Some(reservation) = start_reservation.as_mut() {
                let retain_until_expiry = observation_start_requires_key_retention(&result);
                reservation.finish(result.clone(), retain_until_expiry);
            }
            return result;
        }

        let mut data = JsonObject::new();
        data.insert("sessionId".to_string(), json!(session_id));
        data.insert("ttlMs".to_string(), json!(ttl_ms));
        data.insert("expiresAt".to_string(), json!(expires_at));
        data.insert("providerState".to_string(), json!(if include_uia_events {
            "native_uia_and_lightweight"
        } else { "lightweight" }));
        data.insert("lastRefreshedAt".to_string(), json!(sampled_at));
        data.insert("windowSummaryComplete".to_string(), json!(initial_summary.complete));
        data.insert("enumerationScope".to_string(), json!("visible_titled_top_level"));
        data.insert(
            "initialWindowSummary".to_string(),
            Value::Array(initial_windows.into_iter().map(Value::Object).collect()),
        );
        attach_active_window_observation(&mut data, active_hash.as_deref());
        data.insert(
            "budget".to_string(),
            json!({
                "screenshotsStarted": 0,
                "captureAttempts": 0,
                "captureAttemptsUnknown": 0,
                "fullUiaScansStarted": 0,
                "ocrJobsStarted": 0,
            }),
        );

        let mut evidence = JsonObject::new();
        evidence.insert(
            "policy".to_string(),
            json!("No screenshot, OCR, or full UIA scan was started."),
        );
        evidence.insert(
            "includeWindowSummary".to_string(),
            json!(include_window_summary),
        );
        evidence.insert("windowSummaryComplete".to_string(), json!(initial_summary.complete));
        evidence.insert("nativeRuntime".to_string(), json!("rust"));
        if start_reservation.is_some() {
            evidence.insert("requestKeyAccepted".to_string(), json!(true));
        }
        mark_observation_only(&mut data);
        mark_observation_only(&mut evidence);
        if let Some(native_status) = native_status {
            data.insert("nativeUiaEvents".to_string(), json!(native_status));
            evidence.insert("nativeUiaEvents".to_string(), json!(native_status));
            let after_session = window::SessionSnapshot::capture();
            let minimized_after = crate::providers::action_evidence::minimized_state(uia_hash.as_deref());
            for payload in [&mut data, &mut evidence] {
                crate::providers::action_evidence::attach_session(
                    payload, before_session, after_session, minimized_before, minimized_after,
                );
                payload.insert("route".to_string(), json!("uia-native-events"));
            }
        }
        let result = success(tool, started_at, data, evidence);
        if let Some(reservation) = start_reservation.as_mut() {
            reservation.finish(result.clone(), false);
        }
        result
    }

    pub(super) fn retain_observation_cleanup(
        &self, session_id: &str, expires_at: i64, subscription: uia_events::NativeSubscription,
    ) -> bool {
        if let Ok(mut state) = self.state.write() {
            state.retain_native_cleanup(session_id.to_string(), expires_at, subscription, None)
        } else { false }
    }

    fn failed_observation_subscription(
        &self, failure: uia_events::SubscriptionFailure, session_id: &str, expires_at: i64,
        reservation: Option<&mut super::NativeCleanupReservation<'_>>,
    ) -> crate::providers::ProviderError {
        let mut error = failure.error;
        let cleanup_pending = failure.cleanup.is_some();
        let retry_available = failure.cleanup.is_some_and(|subscription| {
            if let Some(reservation) = reservation {
                reservation.retain(session_id, expires_at, subscription)
            } else {
                self.retain_observation_cleanup(session_id, expires_at, subscription)
            }
        });
        error.payload.insert("sessionId".to_string(), json!(session_id));
        error.payload.insert("nativeCleanupRetryAvailable".to_string(), json!(retry_available));
        error.payload.insert("nativeCleanupPending".to_string(), json!(cleanup_pending));
        error
    }

    fn observation_store_failure(
        &self, tool: &ToolDefinition, started_at: i64, failure: SessionStoreFailure,
        before: window::SessionSnapshot, minimized_before: Option<bool>,
        reservation: Option<&mut super::NativeCleanupReservation<'_>>,
    ) -> JsonObject {
        use crate::providers::ProviderError;
        let (session, mut error, mut next_action) = match failure {
            SessionStoreFailure::Unavailable(session) => (
                session, ProviderError::unavailable("Observation session storage is unavailable."),
                "Inspect storage and native handler cleanup diagnostics before restarting the runtime.",
            ),
            SessionStoreFailure::Expired(session) => {
                let mut error = ProviderError::new(
                    "timeout", "Observation TTL elapsed before session storage.", JsonObject::new(),
                );
                error.payload.insert("degradedReason".to_string(), json!("observation_expired_before_storage"));
                (session, error, "Inspect any native cleanup diagnostics and retry observe.start with a longer ttlMs.")
            }
            SessionStoreFailure::CleanupCapacity(session) => {
                let mut error = ProviderError::unavailable(
                    "Native UIA cleanup retry capacity is exhausted.",
                );
                error.payload.insert("degradedReason".to_string(), json!("native_cleanup_retry_capacity_exhausted"));
                add_native_cleanup_capacity_limit(&mut error.payload);
                (session, error, NATIVE_CLEANUP_CAPACITY_NEXT_ACTION)
            }
        };
        error.payload.insert("sessionId".to_string(), json!(session.id));
        error.payload.insert("expiresAt".to_string(), json!(session.expires_at));
        error.payload.insert("sessionStored".to_string(), json!(false));
        error.payload.insert("dispatched".to_string(), json!(false));
        error.payload.insert("verified".to_string(), json!(false));
        let mut minimized_after = None;
        if let Some(subscription) = session.native_uia {
            let cleanup = subscription.close();
            error.payload.insert("nativeHandlerRemovalAcknowledged".to_string(), json!(cleanup.is_ok()));
            if let Err(cleanup) = cleanup {
                error.payload.insert("nativeCleanupPending".to_string(), json!(true));
                error.payload.insert("nativeUiaCleanupError".to_string(), json!({
                    "code": cleanup.code, "message": cleanup.message, "evidence": cleanup.payload,
                }));
                let retry_available = if let Some(reservation) = reservation {
                    reservation.retain(&session.id, session.expires_at, subscription.clone())
                } else {
                    self.retain_observation_cleanup(
                        &session.id, session.expires_at, subscription.clone(),
                    )
                };
                error.payload.insert("nativeCleanupRetryAvailable".to_string(), json!(retry_available));
                if retry_available {
                    next_action = "Retry observe.stop with this sessionId to acknowledge native handler removal before starting another session.";
                }
            }
            let status = subscription.status();
            minimized_after = crate::providers::action_evidence::minimized_state(
                status.get("windowHandleHash").and_then(Value::as_str),
            );
            error.payload.insert("nativeUiaEvents".to_string(), Value::Object(status));
            error.payload.insert("route".to_string(), json!("uia-native-events"));
        } else {
            error.payload.insert("route".to_string(), json!("none"));
        }
        crate::providers::action_evidence::attach_session(
            &mut error.payload, before, window::SessionSnapshot::capture(), minimized_before, minimized_after,
        );
        self.windows_provider_failure(tool, started_at, &error, next_action)
    }

    fn observe_start_validation_failure(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        input_path: &str,
        message: &str,
    ) -> JsonObject {
        let mut failure = self.validation_failure(tool, started_at, message);
        if let Some(evidence) = failure.get_mut("evidence").and_then(Value::as_object_mut) {
            evidence.insert("inputPath".to_string(), json!(input_path));
            evidence.insert("sessionStored".to_string(), json!(false));
            evidence.insert("windowEnumerationAttempted".to_string(), json!(false));
            evidence.insert("nativeUiaSubscriptionAttempted".to_string(), json!(false));
            screenshot::mark_capture_not_attempted(evidence);
            evidence.insert("dispatched".to_string(), json!(false));
            evidence.insert("verified".to_string(), json!(false));
        }
        failure
    }

    fn drain_native_events(
        &self,
        session: &mut ObservationSession,
        window_refresh_applied: bool,
        snapshot_delta: Option<&mut Vec<JsonObject>>,
    ) -> Result<Option<JsonObject>, crate::providers::ProviderError> {
        self.drain_native_into(
            NativeDrain::prepare(session),
            session,
            window_refresh_applied,
            snapshot_delta,
            Clone::clone,
        )
    }

    fn drain_native_into<T>(
        &self,
        drain: Option<NativeDrain>,
        snapshot: &mut T,
        window_refresh_applied: bool,
        snapshot_delta: Option<&mut Vec<JsonObject>>,
        select: impl FnOnce(&ObservationSession) -> T,
    ) -> Result<Option<JsonObject>, crate::providers::ProviderError> {
        let Some(drain) = drain else {
            return Ok(None);
        };
        // Serialize in-memory dequeue and sequence assignment with session removal and other readers.
        let result = self
            .with_live_session(&drain.session_id, |live| {
                let batch = drain.subscription.drain()?;
                live.push_events(batch.events, snapshot_delta);
                Ok((select(live), batch.status))
            })
            .unwrap_or_else(|| {
                let mut error = crate::providers::ProviderError::new(
                    "target_not_found",
                    "Observation session unavailable before native event collection.",
                    JsonObject::new(),
                );
                error.payload.insert(
                    "degradedReason".to_string(),
                    json!("observation_session_unavailable"),
                );
                error
                    .payload
                    .insert("nativeUiaEvents".to_string(), json!(drain.subscription.status()));
                Err(error)
            });
        let (updated, status) = result.map_err(|mut error| {
            error.payload.insert("sessionId".to_string(), json!(drain.session_id));
            error.payload.insert("lastRefreshedAt".to_string(), json!(drain.last_refreshed_at));
            error.payload.insert("eventCursor".to_string(), json!(drain.cursor));
            error.payload.insert("windowSummaryComplete".to_string(), json!(drain.window_summary_complete));
            error.payload.insert("windowRefreshApplied".to_string(), json!(window_refresh_applied));
            error.payload.insert("route".to_string(), json!("uia-native-events"));
            error.payload.insert("nativeEventBufferDrained".to_string(), json!(false));
            error.payload.insert("dispatched".to_string(), json!(false));
            error.payload.insert("verified".to_string(), json!(false));
            error
        })?;
        // Keep the original page available on failure; replace it only after a successful drain.
        *snapshot = updated;
        Ok(Some(status))
    }

    pub(super) fn observe_snapshot(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let before = window::SessionSnapshot::capture();
        let mut result = self.observe_snapshot_dispatch(tool, started_at, args);
        let observation = window::SessionSnapshot::capture().observation_since(before);
        for key in ["data", "evidence"] {
            if let Some(payload) = result.get_mut(key).and_then(Value::as_object_mut) {
                attach_snapshot_session(payload, observation);
            }
        }
        result
    }

    fn observe_snapshot_dispatch(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let session_id = match args.get("sessionId") {
            Some(Value::String(raw)) if !raw.trim().is_empty() => raw.trim(),
            _ => {
                return self.observe_read_validation_failure(
                    tool,
                    started_at,
                    "$.sessionId",
                    "observe.snapshot requires a non-empty string sessionId.",
                );
            }
        };
        let refresh = match args.get("refresh") {
            None => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => {
                return self.observe_read_validation_failure(
                    tool,
                    started_at,
                    "$.refresh",
                    "observe.snapshot.refresh must be a boolean.",
                );
            }
        };
        let include_frame_diff = match args.get("includeFrameDiff") {
            None => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => {
                return self.observe_read_validation_failure(
                    tool,
                    started_at,
                    "$.includeFrameDiff",
                    "observe.snapshot.includeFrameDiff must be a boolean.",
                );
            }
        };
        let cached_only = match args.get("cachedOnly") {
            None | Some(Value::Bool(false)) => false,
            Some(Value::Bool(true)) if !refresh && !include_frame_diff => true,
            _ => return self.observe_read_validation_failure(
                tool, started_at, "$.cachedOnly",
                SNAPSHOT_CACHE_REQUIREMENTS,
            ),
        };
        let minimized_strategy = match args.get("minimizedStrategy") {
            None => screenshot::MinimizedStrategy::ReportOnly,
            Some(Value::String(raw)) if raw == "report_only" => screenshot::MinimizedStrategy::ReportOnly,
            Some(Value::String(raw)) if raw == "background_wake" && include_frame_diff => {
                screenshot::MinimizedStrategy::BackgroundWake
            }
            Some(_) => {
                return self.observe_read_validation_failure(
                    tool, started_at, "$.minimizedStrategy",
                    SNAPSHOT_WAKE_REQUIREMENTS,
                );
            }
        };
        let explicit_watch_hash = match args.get("windowHandleHash") {
            None => None,
            Some(Value::String(raw)) if !raw.trim().is_empty() => Some(raw.trim().to_string()),
            Some(_) => {
                return self.observe_read_validation_failure(
                    tool,
                    started_at,
                    "$.windowHandleHash",
                    "observe.snapshot.windowHandleHash must be a non-empty string when provided.",
                );
            }
        };

        let mut delta_events: Vec<JsonObject> = Vec::new();
        let mut prepared_frame = None;
        let mut frame_report = None;
        let mut window_refresh_applied = false;
        let mut session = if refresh || include_frame_diff {
            let Some(previous) = self.live_session(session_id) else {
                return self.missing_observation_read(tool, started_at, None);
            };
            let watch_hash = if include_frame_diff {
                let watch_hash = explicit_watch_hash.or_else(|| previous.hints
                    .get("windowHandleHash").and_then(Value::as_str)
                    .filter(|hash| !hash.trim().is_empty()).map(|hash| hash.trim().to_string()));
                let Some(watch_hash) = watch_hash else {
                    return self.observe_read_validation_failure(
                        tool,
                        started_at,
                        "$.windowHandleHash",
                        "includeFrameDiff requires windowHandleHash or a session window hint.",
                    );
                };
                Some(watch_hash)
            } else {
                None
            };
            let curr_windows = match collect_lightweight_window_summary(64) {
                Ok(summary) => summary,
                Err(error) => return self.summary_refresh_failure(tool, started_at, error),
            };
            let curr_active = current_active_window_hash();
            let observed_at = Instant::now();
            let sampled_at = now_ms();
            if let Some(watch_hash) = watch_hash {
                prepared_frame = self.capture_if_session_live(session_id, || {
                    prepare_frame_observation(&watch_hash, minimized_strategy, &previous)
                });
                if prepared_frame.is_none() {
                    return self.missing_observation_read(tool, started_at, None);
                }
            }
            let Some(updated) = self.update_session(session_id, |s| {
                let (mut emitted, applied) = refresh_window_summary(
                    s, curr_windows, curr_active, sampled_at, observed_at,
                );
                window_refresh_applied = applied;

                if let Some(prepared) = &prepared_frame {
                    let (report, event) = apply_frame_observation(s, prepared);
                    frame_report = Some(report);
                    if let Some(event) = event {
                        emitted.push(event);
                    }
                }

                s.push_events(emitted, Some(&mut delta_events));
            }) else {
                return self.missing_observation_read(tool, started_at, prepared_frame);
            };
            updated
        } else {
            let Some(session) = self.live_session(session_id) else {
                return self.missing_observation_read(tool, started_at, None);
            };
            session
        };

        let drain = if cached_only {
            Ok(None)
        } else {
            self.drain_native_events(&mut session, window_refresh_applied, Some(&mut delta_events))
        };
        let native_status = match drain {
            Ok(status) => status,
            Err(mut error) => {
                attach_observation_receipts(&mut error.payload, delta_events.iter());
                if let Some(report) = frame_report {
                    retain_snapshot_frame(&mut error.payload, report);
                }
                return self.windows_provider_failure(
                    tool, started_at, &error,
                    "Inspect native UIA diagnostics and any frameObservation. Call observe.start if the session is unavailable.",
                );
            }
        };
        let native_drained = native_status.is_some();
        let mut data = JsonObject::new();
        data.insert("sessionId".to_string(), json!(session.id));
        data.insert("createdAt".to_string(), json!(session.created_at));
        data.insert("lastRefreshedAt".to_string(), json!(session.last_refreshed_at));
        data.insert("expiresAt".to_string(), json!(session.expires_at));
        data.insert("windowSummaryComplete".to_string(), json!(session.window_summary_complete));
        data.insert("enumerationScope".to_string(), json!("visible_titled_top_level"));
        data.insert(
            "knownWindows".to_string(),
            Value::Array(session.window_summary.into_iter().map(Value::Object).collect()),
        );
        attach_active_window_observation(&mut data, session.active_window_hash.as_deref());
        data.insert("eventCursor".to_string(), json!(session.cursor));
        if refresh || include_frame_diff || native_drained {
            data.insert("deltaEventCount".to_string(), json!(delta_events.len()));
            data.insert(
                "deltaEvents".to_string(),
                Value::Array(delta_events.into_iter().map(Value::Object).collect()),
            );
        }
        data.insert(
            "budgetUsage".to_string(),
            json!({
                "eventsBuffered": session.events.len(),
                "droppedEvents": session.dropped_events,
                "screenshotsStarted": session.screenshots_started,
                "captureAttempts": session.capture_attempts,
                "captureAttemptsUnknown": session.capture_attempts_unknown,
                "fullUiaScansStarted": 0,
                "ocrJobsStarted": 0,
            }),
        );
        let mut evidence = JsonObject::new();
        if cached_only {
            data.insert("cachedOnly".to_string(), json!(true));
            evidence.insert("nativeEventBufferDrained".to_string(), json!(false));
        }
        evidence.insert("cacheOnly".to_string(), json!(!(refresh || include_frame_diff || native_drained)));
        evidence.insert("refreshed".to_string(), json!(refresh || include_frame_diff || native_drained));
        evidence.insert("windowRefreshApplied".to_string(), json!(window_refresh_applied));
        evidence.insert("windowSummaryComplete".to_string(), json!(session.window_summary_complete));
        evidence.insert(
            "stalenessMs".to_string(),
            json!(now_ms().saturating_sub(session.last_refreshed_at)),
        );
        evidence.insert("nativeRuntime".to_string(), json!("rust"));
        if let Some(status) = native_status {
            attach_native_drain_status(&mut data, &mut evidence, status);
        }
        let frame_error = prepared_frame.and_then(|frame| frame.outcome.err());
        finish_snapshot(tool, started_at, data, evidence, frame_report, frame_error)
    }

    fn summary_refresh_failure(
        &self, tool: &ToolDefinition, started_at: i64, mut error: crate::providers::ProviderError,
    ) -> JsonObject {
        mark_summary_failure(&mut error.payload);
        self.windows_provider_failure(
            tool, started_at, &error,
            "Window enumeration failed. This read did not update the session or drain events. Retry the refresh.",
        )
    }

    fn capture_if_session_live(
        &self, session_id: &str, capture: impl FnOnce() -> FrameObservation,
    ) -> Option<FrameObservation> {
        // Enumeration can outlive the session. Release the lock before any wake or capture.
        self.with_live_session(session_id, |_| ())?;
        Some(capture())
    }

    fn missing_observation_read(
        &self, tool: &ToolDefinition, started_at: i64, prepared_frame: Option<FrameObservation>,
    ) -> JsonObject {
        let mut result = self.missing_observation_session(tool, started_at);
        if let Some(evidence) = result.get_mut("evidence").and_then(Value::as_object_mut) {
            evidence.insert("degradedReason".to_string(), json!("observation_session_unavailable"));
            if let Some(frame) = prepared_frame {
                let mut report = frame.evidence;
                report.insert("observationCompleted".to_string(), json!(false));
                report.insert("observationStatus".to_string(), json!("session_unavailable"));
                report.insert("visualChangeObserved".to_string(), Value::Null);
                evidence.insert("windowRefreshApplied".to_string(), json!(false));
                evidence.insert("nativeEventBufferDrained".to_string(), json!(false));
                retain_snapshot_frame(evidence, report);
            } else {
                mark_observation_read_skipped(evidence);
            }
        }
        result
    }

    fn missing_observation_session(&self, tool: &ToolDefinition, started_at: i64) -> JsonObject {
        let mut evidence = JsonObject::new();
        evidence.insert("nativeRuntime".to_string(), json!("rust"));
        failure(
            tool, started_at, "target_not_found", "Observation session was not found or expired.",
            "Call observe.start to create a fresh session.", evidence, false,
        )
    }

    pub(super) fn observe_events(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let before = window::SessionSnapshot::capture();
        let mut result = self.observe_events_dispatch(tool, started_at, args);
        let observation = window::SessionSnapshot::capture().observation_since(before);
        for key in ["data", "evidence"] {
            if let Some(payload) = result.get_mut(key).and_then(Value::as_object_mut) {
                observation.attach(payload, true);
                mark_observation_only(payload);
            }
        }
        result
    }

    fn observe_events_dispatch(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let requested_cursor = match self.events_integer_argument(tool, started_at, args, "cursor", 0, 0..=usize::MAX) {
            Ok(value) => value,
            Err(failure) => return failure,
        };
        let limit = match self.events_integer_argument(tool, started_at, args, "limit", 25, 1..=100) {
            Ok(value) => value,
            Err(failure) => return failure,
        };
        let session_id = match args.get("sessionId") {
            Some(Value::String(raw)) if !raw.trim().is_empty() => raw.trim(),
            _ => {
                return self.observe_read_validation_failure(
                    tool,
                    started_at,
                    "$.sessionId",
                    "observe.events requires a non-empty string sessionId.",
                );
            }
        };
        let refresh = match args.get("refresh") {
            None => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => {
                return self.observe_read_validation_failure(
                    tool,
                    started_at,
                    "$.refresh",
                    "observe.events.refresh must be a boolean.",
                );
            }
        };
        let cached_only = match args.get("cachedOnly") {
            None | Some(Value::Bool(false)) => false,
            Some(Value::Bool(true)) if !refresh => true,
            _ => return self.observe_read_validation_failure(
                tool, started_at, "$.cachedOnly",
                EVENTS_CACHE_REQUIREMENTS,
            ),
        };
        // Keep a page for failure receipts, not a copy of all events and windows.
        let select = |s: &ObservationSession| EventPage::read(s, requested_cursor, limit);
        let read = |s: &mut ObservationSession| {
            let drain = if cached_only { None } else { NativeDrain::prepare(s) };
            (select(s), drain)
        };
        let mut refresh_applied = false;
        let current = if refresh {
            if self.with_live_session(session_id, |_| ()).is_none() {
                return self.missing_observation_read(tool, started_at, None);
            }
            let curr_windows = match collect_lightweight_window_summary(64) {
                Ok(summary) => summary,
                Err(error) => return self.summary_refresh_failure(tool, started_at, error),
            };
            let curr_active = current_active_window_hash();
            let observed_at = Instant::now();
            let now = now_ms();
            self.with_live_session(session_id, |s| {
                let (emitted, applied) = refresh_window_summary(s, curr_windows, curr_active, now, observed_at);
                refresh_applied = applied;
                s.push_events(emitted, None);
                read(s)
            })
        } else {
            self.with_live_session(session_id, read)
        };
        let Some((mut page, drain)) = current else {
            return self.missing_observation_read(tool, started_at, None);
        };
        let native = self.drain_native_into(drain, &mut page, refresh_applied, None, select);
        let next_cursor = page.cursor + page.events.len();

        let mut data = JsonObject::new();
        data.insert("cursor".to_string(), json!(page.cursor));
        data.insert("nextCursor".to_string(), json!(next_cursor));
        data.insert("totalEvents".to_string(), json!(page.total));
        data.insert("droppedEvents".to_string(), json!(page.dropped));
        data.insert("missedEvents".to_string(), json!(page.dropped.saturating_sub(requested_cursor)));
        let mut evidence = JsonObject::new();
        if cached_only {
            data.insert("cachedOnly".to_string(), json!(true));
            evidence.insert("nativeEventBufferDrained".to_string(), json!(false));
        }
        attach_observation_receipts(&mut evidence, page.events.iter());
        attach_frame_event_receipts(&mut evidence, page.events.iter());
        let native_status = match native {
            Ok(status) => status,
            Err(mut error) => {
                error.payload.extend(data);
                error.payload.extend(evidence);
                return self.windows_provider_failure(
                    tool,
                    started_at,
                    &error,
                    "Inspect native UIA diagnostics. Call observe.start if the session is unavailable.",
                );
            }
        };
        data.insert("sessionId".to_string(), json!(session_id));
        data.insert("events".to_string(), Value::Array(page.events.into_iter().map(Value::Object).collect()));
        data.insert("bounded".to_string(), json!(true));
        data.insert("windowSummaryComplete".to_string(), json!(page.window_summary_complete));
        attach_active_window_observation(&mut data, page.active_window_hash.as_deref());

        evidence.insert("bufferSize".to_string(), json!(page.buffer_size));
        evidence.insert("refreshed".to_string(), json!(refresh));
        evidence.insert("windowRefreshApplied".to_string(), json!(refresh_applied));
        evidence.insert("nativeRuntime".to_string(), json!("rust"));
        if let Some(status) = native_status {
            attach_native_drain_status(&mut data, &mut evidence, status);
        }
        success(tool, started_at, data, evidence)
    }

    fn events_integer_argument(
        &self, tool: &ToolDefinition, started_at: i64, args: &JsonObject,
        name: &str, default: usize, range: std::ops::RangeInclusive<usize>,
    ) -> Result<usize, JsonObject> {
        let Some(value) = args.get(name) else {
            return Ok(default);
        };
        let parsed = value.as_u64().and_then(|number| usize::try_from(number).ok()).or_else(|| {
            value.as_f64().filter(|number| {
                number.is_finite() && number.fract() == 0.0 && *number >= 0.0
                    && *number < 2_f64.powi(usize::BITS as i32)
            }).map(|number| number as usize)
        }).filter(|number| range.contains(number));
        if let Some(number) = parsed {
            return Ok(number);
        }
        Err(self.observe_read_validation_failure(
            tool,
            started_at,
            &format!("$.{name}"),
            &format!("observe.events.{name} must be an integer between {} and {}.", range.start(), range.end()),
        ))
    }

    fn observe_read_validation_failure(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        input_path: &str,
        message: &str,
    ) -> JsonObject {
        let mut failure = self.validation_failure(tool, started_at, message);
        if let Some(evidence) = failure.get_mut("evidence").and_then(Value::as_object_mut) {
            evidence.insert("inputPath".to_string(), json!(input_path));
            mark_observation_read_skipped(evidence);
        }
        failure
    }

    pub(super) fn observe_stop(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        let session_id = match args.get("sessionId") {
            Some(Value::String(raw)) if !raw.trim().is_empty() => raw.trim(),
            _ => {
                let mut res = self.validation_failure(
                    tool,
                    started_at,
                    "observe.stop requires a non-empty string sessionId.",
                );
                if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                    ev.insert("inputPath".to_string(), json!("$.sessionId"));
                    ev.insert("releasedBuffers".to_string(), json!(false));
                    ev.insert("dispatched".to_string(), json!(false));
                    ev.insert("verified".to_string(), json!(false));
                }
                return res;
            }
        };
        let before = window::SessionSnapshot::capture();
        // Clone only the lease and release the lock before waiting on the UIA worker.
        let native = self.state.read().ok().and_then(|state| {
            state.sessions.get(session_id)
                .and_then(|session| session.native_uia.clone().map(|native| (native, session.expires_at)))
                .or_else(|| state.pending_native_cleanup.get(session_id)
                    .map(|pending| (pending.subscription.clone(), pending.expires_at)))
        });
        let native_before = native.as_ref().map(|(subscription, _)| subscription.status());
        let hash = native_before.as_ref().and_then(|status| status.get("windowHandleHash")).and_then(Value::as_str);
        let minimized_before = crate::providers::action_evidence::minimized_state(hash);
        let native_status = if let Some((subscription, expires_at)) = native {
            match subscription.close() {
                Ok(status) => Some(status),
                Err(mut error) => {
                    crate::providers::action_evidence::attach_session(
                        &mut error.payload, before, window::SessionSnapshot::capture(),
                        minimized_before, crate::providers::action_evidence::minimized_state(hash),
                    );
                    error.payload.insert("route".to_string(), json!("uia-native-events"));
                    error.payload.insert("sessionId".to_string(), json!(session_id));
                    error.payload.insert("sessionExpired".to_string(), json!(now_ms() >= expires_at));
                    error.payload.insert("releasedBuffers".to_string(), json!(false));
                    error.payload.insert("nativeHandlerRemovalAcknowledged".to_string(), json!(false));
                    error.payload.insert("dispatched".to_string(), json!(false));
                    error.payload.insert("verified".to_string(), json!(false));
                    return self.windows_provider_failure(
                        tool, started_at, &error,
                        "Native handler removal was not acknowledged. Retry observe.stop with this sessionId.",
                    );
                }
            }
        } else { None };
        let removed = self.delete_session(session_id);
        let expired = removed.ok().flatten();
        let existed = expired.is_some();
        let mut data = JsonObject::new();
        data.insert("sessionId".to_string(), json!(session_id));
        data.insert("stopped".to_string(), json!(existed));
        let mut evidence = JsonObject::new();
        evidence.insert("releasedBuffers".to_string(), json!(existed));
        evidence.insert("nativeRuntime".to_string(), json!("rust"));
        evidence.insert("sessionExpired".to_string(), json!(expired));
        mark_observation_only(&mut data);
        mark_observation_only(&mut evidence);
        let after = window::SessionSnapshot::capture();
        let minimized_after = crate::providers::action_evidence::minimized_state(hash);
        crate::providers::action_evidence::attach_session(&mut evidence, before, after, minimized_before, minimized_after);
        if let Some(status) = native_status {
            data.insert("nativeUiaEvents".to_string(), json!(status));
            evidence.insert("nativeUiaEvents".to_string(), json!(status));
            crate::providers::action_evidence::attach_session(&mut data, before, after, minimized_before, minimized_after);
            for payload in [&mut data, &mut evidence] {
                payload.insert("nativeHandlerRemovalAcknowledged".to_string(), json!(true));
                payload.insert("route".to_string(), json!("uia-native-events"));
            }
        } else {
            evidence.insert("route".to_string(), json!("none"));
        }
        if removed.is_err() {
            evidence.insert("degradedReason".to_string(), json!("observation_storage_unavailable"));
            return failure(
                tool, started_at, "provider_unavailable", "Observation session storage is unavailable.",
                "Inspect native handler cleanup diagnostics and restart the runtime.", evidence, false,
            );
        }
        success(tool, started_at, data, evidence)
    }

    pub(super) fn observe_wait_for(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let before = window::SessionSnapshot::capture();
        let mut result = self.observe_wait_for_dispatch(tool, started_at, args);
        let observation = window::SessionSnapshot::capture().observation_since(before);
        for key in ["data", "evidence"] {
            if let Some(payload) = result.get_mut(key).and_then(Value::as_object_mut) {
                if args.get("condition").and_then(Value::as_str).map(str::trim) == Some("frame_changed") {
                    payload.insert("dispatched".to_string(), json!(false));
                    payload.insert("verified".to_string(), json!(false));
                    payload.entry("observationCompleted".to_string()).or_insert(json!(false));
                    payload.entry("visualChangeObserved".to_string()).or_insert(Value::Null);
                    payload.entry("visualChangeObservedDuringWait".to_string()).or_insert(Value::Null);
                    payload.entry("matched".to_string()).or_insert(json!(false));
                    payload.entry("conditionVerified".to_string()).or_insert(json!(false));
                }
                attach_wait_observation(payload, observation);
                payload.entry("condition".to_string()).or_insert_with(|| {
                    args.get("condition").cloned().unwrap_or(Value::Null)
                });
            }
        }
        result
    }

    fn observe_wait_for_dispatch(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        for key in args.keys() {
            if !matches!(
                key.as_str(),
                "condition"
                    | "sinceSequenceNumber"
                    | "expectedToggleState"
                    | "expectedExpansionState"
                    | "expectedValue"
                    | "minimumRangeValue"
                    | "maximumRangeValue"
                    | "sessionId"
                    | "windowHandleHash"
                    | "query"
                    | "timeoutMs"
                    | "intervalMs"
                    | "eventFallbackMs"
                    | "minChangeRatio"
                    | "channelThreshold"
            ) {
                return self.wait_validation_failure(
                    tool,
                    started_at,
                    &format!("$.{key}"),
                    "wait_argument_invalid",
                    &format!("Unsupported observe.waitFor field '{key}'."),
                );
            }
        }
        let condition = args
            .get("condition")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let clipboard_baseline = match crate::plan::validate_clipboard_wait(args) {
            Ok(baseline) => baseline,
            Err(error) => return self.wait_validation_failure(tool, started_at, &error.input_path,
                "wait_clipboard_argument_invalid", &error.message),
        };
        if let Some(since) = clipboard_baseline {
            let timeout_ms = match self.wait_integer_argument(tool, started_at, args, "timeoutMs", 3000, 50..=30000) {
                Ok(value) => value, Err(failure) => return failure,
            };
            let interval_ms = match self.wait_integer_argument(tool, started_at, args, "intervalMs", WAIT_INTERVAL_MS, 50..=2000) {
                Ok(value) => value, Err(failure) => return failure,
            };
            let start = Instant::now();
            return ClipboardChangeWait {
                since,
                timeout: Duration::from_millis(timeout_ms), interval: Duration::from_millis(interval_ms),
            }.run(tool, started_at, crate::providers::clipboard::clipboard_sequence_number,
                || start.elapsed(), std::thread::sleep);
        }
        if !native_wait_condition(condition) && !matches!(
            condition,
            "text_present"
                | "text_absent"
                | "image_present"
                | "image_absent"
                | "frame_changed"
                | "window_present"
                | "window_absent"
                | "dom_present"
                | "dom_absent"
                | "dom_value_equals"
                | "dom_expansion_state"
                | "dom_enabled"
                | "dom_disabled"
        ) {
            return self.wait_validation_failure(
                tool,
                started_at,
                "$.condition",
                "wait_condition_invalid",
                "observe.waitFor requires a valid condition.",
            );
        }

        let expected_toggle_state = match (condition, args.get("expectedToggleState")) {
            ("uia_toggle_state", Some(Value::String(state)))
                if matches!(state.as_str(), "off" | "on" | "indeterminate") => state.as_str(),
            ("uia_toggle_state", _) => {
                return self.wait_validation_failure(
                    tool, started_at, "$.expectedToggleState", "wait_expected_toggle_state_invalid",
                    "uia_toggle_state requires expectedToggleState=off/on/indeterminate.",
                );
            }
            (_, None) => "",
            (_, Some(_)) => {
                return self.wait_validation_failure(
                    tool, started_at, "$.expectedToggleState", "wait_expected_toggle_state_unsupported",
                    "expectedToggleState is supported only for condition=uia_toggle_state.",
                );
            }
        };
        let expected_expansion_state = match (condition, args.get("expectedExpansionState")) {
            ("dom_expansion_state", Some(Value::String(state)))
                if matches!(state.as_str(), "collapsed" | "expanded") => state.as_str(),
            ("dom_expansion_state", _) => {
                return self.wait_validation_failure(
                    tool, started_at, "$.expectedExpansionState", "wait_expected_expansion_state_invalid",
                    "dom_expansion_state requires expectedExpansionState=collapsed/expanded.",
                );
            }
            ("uia_expansion_state", Some(Value::String(state)))
                if matches!(state.as_str(), "collapsed" | "expanded" | "partiallyExpanded" | "leafNode") => state.as_str(),
            ("uia_expansion_state", _) => {
                return self.wait_validation_failure(
                    tool, started_at, "$.expectedExpansionState", "wait_expected_expansion_state_invalid",
                    "uia_expansion_state requires expectedExpansionState=collapsed/expanded/partiallyExpanded/leafNode.",
                );
            }
            (_, None) => "",
            (_, Some(_)) => {
                return self.wait_validation_failure(
                    tool, started_at, "$.expectedExpansionState", "wait_expected_expansion_state_unsupported",
                    "expectedExpansionState is supported only for condition=uia_expansion_state or dom_expansion_state.",
                );
            }
        };

        if let Err(error) = crate::plan::validate_range_wait(args) {
            return self.wait_validation_failure(tool, started_at, &error.input_path,
                "wait_range_bounds_invalid", &error.message);
        }
        if let Err(error) = crate::plan::validate_value_wait(args) {
            return self.wait_validation_failure(tool, started_at, &error.input_path,
                "wait_expected_value_invalid", &error.message);
        }
        let expected_value = args.get("expectedValue").and_then(Value::as_str).unwrap_or("");
        let mut range_bounds = JsonObject::new();
        for key in ["minimumRangeValue", "maximumRangeValue"] {
            if let Some(value) = args.get(key) {
                range_bounds.insert(key.into(), value.clone());
            }
        }
        let range_bounds = Value::Object(range_bounds);

        let timeout_ms = match self.wait_integer_argument(tool, started_at, args, "timeoutMs", 3000, 50..=30000) {
            Ok(value) => value,
            Err(failure) => return failure,
        };
        let interval_ms = match self.wait_integer_argument(tool, started_at, args, "intervalMs", WAIT_INTERVAL_MS, 50..=2000) {
            Ok(value) => value,
            Err(failure) => return failure,
        };
        let min_change_ratio = match self.wait_min_change_ratio(tool, started_at, args) {
            Ok(value) => value,
            Err(failure) => return failure,
        };
        let channel_threshold = match self.wait_integer_argument(tool, started_at, args, "channelThreshold", 16, 1..=255) {
            Ok(value) => value as u8,
            Err(failure) => return failure,
        };

        let mut query = match args.get("query") {
            None => JsonObject::new(),
            Some(Value::Object(obj)) => obj.clone(),
            Some(_) => {
                return self.wait_validation_failure(
                    tool,
                    started_at,
                    "$.query",
                    "wait_query_invalid",
                    "observe.waitFor.query must be an object.",
                );
            }
        };
        if dom_wait_condition(condition) {
            if let Some(field) = ["windowHandleHash", "sessionId"].into_iter().find(|key| args.contains_key(*key)) {
                return self.wait_validation_failure(tool, started_at, &format!("$.{field}"),
                    "dom_wait_scope_invalid", "DOM waits use CDP page filters, not a window or native session.");
            }
            if let Err(error) = dom::validate_dom_wait_query(&query) {
                let path = error.payload.get("inputPath").and_then(Value::as_str).unwrap_or("$");
                return self.wait_validation_failure(tool, started_at, path,
                    "dom_wait_query_invalid", &error.message);
            }
            if !self.dom_wait_enabled() {
                let mut evidence = JsonObject::new();
                mark_wait_skipped(&mut evidence, "dom_provider_disabled");
                evidence.insert("enableEnv".into(), json!("WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER"));
                return failure(tool, started_at, "capability_disabled", "DOM waiting requires the DOM provider.",
                    "Enable the DOM provider for this trusted runtime and configure a loopback CDP endpoint.", evidence, false);
            }
        }
        if let Some(value) = query.get("processId") {
            if !matches!(condition, "window_present" | "window_absent") {
                return self.wait_validation_failure(
                    tool, started_at, "$.query.processId", "wait_process_id_unsupported",
                    "query.processId is supported only for window_present and window_absent.",
                );
            }
            if window_process_id(value).is_none() {
                return self.wait_validation_failure(
                    tool, started_at, "$.query.processId", "wait_process_id_invalid",
                    "query.processId must be an integer between 1 and 4294967295.",
                );
            }
        }
        let mut selected: Option<&str> = None;
        for (source, path) in [(args, "$.windowHandleHash"), (&query, "$.query.windowHandleHash")] {
            let Some(value) = source.get("windowHandleHash") else { continue };
            let Some(hash) = value.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                return self.wait_validation_failure(
                    tool, started_at, path, "wait_window_handle_hash_invalid",
                    "observe.waitFor requires a non-empty string for each supplied windowHandleHash.",
                );
            };
            if selected.is_some_and(|existing| !existing.eq_ignore_ascii_case(hash)) {
                return self.wait_validation_failure(
                    tool, started_at, "$.windowHandleHash", "wait_window_handle_hash_conflict",
                    "observe.waitFor.windowHandleHash conflicts with query.windowHandleHash.",
                );
            }
            selected = Some(hash);
        }
        if let Some(hash) = selected {
            query.insert("windowHandleHash".to_string(), json!(hash));
        }
        if matches!(condition, "window_present" | "window_absent") {
            // Validate once before polling. A top-level hash can stand in for an empty query.
            if query.is_empty() {
                return self.wait_validation_failure(
                    tool, started_at, "$.query", "window_selector_invalid",
                    "Window conditions require a non-empty window selector.",
                );
            }
            if let Some(raw) = args.get("query")
                && let Some(issue) = crate::schema_validation::validate_against_schema(
                    raw, &crate::catalog::WINDOW_QUERY_SCHEMA, "$.query",
                )
            {
                return self.wait_validation_failure(
                    tool, started_at, &issue.path, "window_selector_invalid",
                    "Use windowHandleHash, titleContains or titleExact (never both), className, processName or processId. String selectors must be non-blank.",
                );
            }
        }
        let boolean_wait = boolean_wait_state(condition).is_some();
        let control_wait = boolean_wait || matches!(condition, "uia_expansion_state" | "uia_range_value" | "uia_value_equals");
        if native_wait_condition(condition) && (control_wait || args.contains_key("query")) {
            let schema = if control_wait {
                &crate::catalog::UIA_CONTROL_QUERY_SCHEMA
            } else {
                &crate::catalog::UIA_QUERY_SCHEMA
            };
            if let Some(issue) = crate::schema_validation::validate_against_schema(
                args.get("query").unwrap_or(&Value::Null), schema, "$.query",
            ) {
                let message = if control_wait && issue.path == "$.query" {
                    "Select a control by automationId, name, nameExact, controlType, className or runtimeIdHash."
                } else {
                    "Use non-blank UIA selectors. Specify name for a substring or nameExact for the full name, never both."
                };
                return self.wait_validation_failure(
                    tool, started_at, &issue.path, "uia_query_selector_invalid", message,
                );
            }
        }
        let frame_region = if condition == "frame_changed" {
            match frame_wait_region(&query) {
                Ok(region) => region,
                Err(path) => return self.wait_validation_failure(
                    tool, started_at, &path,
                    "frame_region_invalid", "Use a rectangle with nonnegative integer offsets and positive dimensions that fits in the captured frame.",
                ),
            }
        } else { None };
        let mut pacer = match self.wait_pacer(tool, started_at, args, condition, &mut query, interval_ms) {
            Ok(pacer) => pacer,
            Err(failure) => return failure,
        };
        if (condition == "uia_toggle_state" || control_wait) && !query.contains_key("windowHandleHash") {
            return self.wait_validation_failure(
                tool, started_at, "$.windowHandleHash", "wait_window_handle_hash_missing",
                "UIA state conditions require an explicit windowHandleHash or a native observation session.",
            );
        }
        let mut result = self.observe_wait_for_condition(
            tool, started_at,
            WaitCondition { condition, expected_toggle_state, expected_expansion_state, expected_value, range_bounds, query, frame_region, timeout_ms, min_change_ratio, channel_threshold },
            &mut pacer,
        );
        // A provider can fail before a baseline or comparison supplies the region.
        if let Some(region) = frame_region
            && let Some(evidence) = result.get_mut("evidence").and_then(Value::as_object_mut)
        {
            evidence.entry("frameRegion").or_insert_with(|| json!(region));
        }
        pacer.attach(&mut result);
        result
    }

    fn wait_validation_failure(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        input_path: &str,
        degraded_reason: &str,
        message: &str,
    ) -> JsonObject {
        let mut failure = self.validation_failure(tool, started_at, message);
        if let Some(evidence) = failure.get_mut("evidence").and_then(Value::as_object_mut) {
            evidence.insert("inputPath".to_string(), json!(input_path));
            mark_wait_skipped(evidence, degraded_reason);
        }
        failure
    }

    pub(super) fn dom_wait_enabled(&self) -> bool {
        crate::catalog::tool_by_name("dom.find").is_some_and(|tool| crate::catalog::is_tool_enabled(&tool, &self.env))
    }

    fn wait_integer_argument(
        &self, tool: &ToolDefinition, started_at: i64, args: &JsonObject,
        name: &str, default: u64, range: std::ops::RangeInclusive<u64>,
    ) -> Result<u64, JsonObject> {
        let Some(value) = args.get(name) else {
            return Ok(default);
        };
        let number = value.as_f64().filter(|number| {
            number.fract() == 0.0 && (*range.start() as f64..=*range.end() as f64).contains(number)
        });
        if let Some(number) = number {
            return Ok(number as u64);
        }
        Err(self.wait_validation_failure(
            tool, started_at,
            &format!("$.{name}"),
            "wait_integer_argument_invalid",
            &format!("observe.waitFor.{name} must be an integer between {} and {}.", range.start(), range.end()),
        ))
    }

    fn wait_min_change_ratio(
        &self, tool: &ToolDefinition, started_at: i64, args: &JsonObject,
    ) -> Result<f64, JsonObject> {
        let Some(value) = args.get("minChangeRatio") else {
            return Ok(0.01);
        };
        if let Some(ratio) = value.as_f64().filter(|ratio| (0.0001..=1.0).contains(ratio)) {
            return Ok(ratio);
        }
        Err(self.wait_validation_failure(
            tool, started_at,
            "$.minChangeRatio",
            "wait_min_change_ratio_invalid",
            "observe.waitFor.minChangeRatio must be a number between 0.0001 and 1.0.",
        ))
    }

    fn wait_pacer(
        &self, tool: &ToolDefinition, started_at: i64, args: &JsonObject,
        condition: &str, query: &mut JsonObject, interval_ms: u64,
    ) -> Result<WaitPacer, JsonObject> {
        let fallback_ms = self.wait_integer_argument(
            tool,
            started_at,
            args,
            "eventFallbackMs",
            WAIT_EVENT_FALLBACK_MS,
            50..=10000,
        )?;
        let mut pacer = WaitPacer::polling(interval_ms);
        let Some(session_argument) = args.get("sessionId") else {
            return Ok(pacer);
        };
        let Some(session_id) = session_argument.as_str().map(str::trim).filter(|id| !id.is_empty()) else {
            return Err(self.wait_validation_failure(
                tool,
                started_at,
                "$.sessionId",
                "wait_session_id_invalid",
                "Native wait requires a nonempty sessionId.",
            ));
        };
        if !native_wait_condition(condition) {
            return Err(self.wait_validation_failure(
                tool,
                started_at,
                "$.sessionId",
                "wait_session_condition_unsupported",
                "sessionId supports uia_present, uia_absent, uia_toggle_state, uia_expansion_state, uia_range_value, uia_value_equals, uia_enabled, uia_disabled, uia_onscreen, uia_offscreen, uia_selected and uia_unselected only.",
            ));
        }
        if fallback_ms < interval_ms {
            return Err(self.wait_validation_failure(
                tool,
                started_at,
                "$.eventFallbackMs",
                "wait_event_fallback_below_interval",
                "eventFallbackMs must be at least intervalMs for native UIA waiting.",
            ));
        }
        let Some(native) = self.with_live_session(session_id, |session| session.native_uia.clone()) else {
            let mut result = self.missing_observation_session(tool, started_at);
            if let Some(evidence) = result.get_mut("evidence").and_then(Value::as_object_mut) {
                mark_wait_skipped(evidence, "observation_session_unavailable");
                evidence.insert("nativeEventsRequired".to_string(), json!(true));
            }
            return Err(result);
        };
        let Some(subscription) = native else {
            let mut evidence = JsonObject::new();
            mark_wait_skipped(&mut evidence, "native_uia_subscription_unavailable");
            evidence.insert("nativeEventsRequired".to_string(), json!(true));
            evidence.insert("sessionId".to_string(), json!(session_id));
            return Err(failure(
                tool, started_at, "provider_unavailable",
                "The observation session has no native UIA subscription.",
                "Create observe.start(includeUiaEvents=true) for the target, or omit sessionId for explicit interval polling.",
                evidence, false,
            ));
        };
        let status = subscription.status();
        let hash = status.get("windowHandleHash").and_then(Value::as_str).unwrap_or("");
        let selected_hash = query.get("windowHandleHash").and_then(Value::as_str)
            .map(str::trim).filter(|hash| !hash.is_empty());
        if selected_hash.is_some_and(|selected| !selected.eq_ignore_ascii_case(hash)) {
            return Err(self.wait_validation_failure(
                tool,
                started_at,
                if args.contains_key("windowHandleHash") { "$.windowHandleHash" } else { "$.query.windowHandleHash" },
                "wait_session_window_mismatch",
                "The wait query must use the native observation session's target window.",
            ));
        }
        let hash = hash.to_string();
        query.insert("windowHandleHash".to_string(), json!(hash));
        let before = window::SessionSnapshot::capture();
        let minimized_before = crate::providers::action_evidence::minimized_state(Some(&hash));
        pacer.native = Some(NativeWait {
            session_id: session_id.to_string(), subscription,
            window_hash: hash, before, minimized_before, cursor: 0, fallback_ms,
        });
        Ok(pacer)
    }

    fn observe_wait_for_condition(
        &self, tool: &ToolDefinition, started_at: i64,
        parameters: WaitCondition<'_>, pacer: &mut WaitPacer,
    ) -> JsonObject {
        let WaitCondition { condition, expected_toggle_state, expected_expansion_state, expected_value, range_bounds, query, frame_region, timeout_ms, min_change_ratio, channel_threshold } = parameters;
        let window_hash = query.get("windowHandleHash").and_then(Value::as_str)
            .unwrap_or("").to_string();

        let start_inst = Instant::now();
        let deadline = start_inst + Duration::from_millis(timeout_ms);
        let mut attempts: u64 = 0;
        let mut last_observation = None;

        if condition == "frame_changed" {
            if window_hash.is_empty() {
                return self.wait_validation_failure(
                    tool,
                    started_at,
                    "$.windowHandleHash",
                    "wait_window_handle_hash_missing",
                    "observe.waitFor(condition=frame_changed) requires windowHandleHash.",
                );
            }
            #[cfg(windows)]
            {
                let capture_options = match screenshot::CaptureOptions::for_visual_query(&query) {
                    Ok(options) => options,
                    Err(err) => return self.wait_for_provider_failure(
                        tool, started_at, err, attempts, start_inst, last_observation,
                    ),
                };
                let mut target = None;
                let mut capture = || screenshot::capture_bound_frame(&window_hash, capture_options, &mut target);
                let baseline = match capture() {
                    Ok(frame) => frame,
                    Err(err) => {
                        return self.wait_for_provider_failure(
                            tool, started_at, frame_wait_capture_failure(err, None, None),
                            attempts, start_inst, last_observation,
                        );
                    }
                };
                let baseline_capture = baseline.capture_evidence();
                let (mut frames, baseline_observation) = match FrameWait::begin(&baseline, frame_region) {
                    Ok(state) => state,
                    Err(err) => return self.wait_for_provider_failure(
                        tool, started_at, err, attempts, start_inst, last_observation,
                    ),
                };
                last_observation = Some(baseline_observation);
                loop {
                    let now = Instant::now();
                    if now >= deadline {
                        break;
                    }
                    match pacer.wait(deadline) {
                        Ok(true) => {}
                        Ok(false) => break,
                        Err(err) => return self.wait_for_provider_failure(
                            tool, started_at, err, attempts, start_inst, last_observation,
                        ),
                    }
                    attempts += 1;
                    let current = match capture() {
                        Ok(frame) => frame,
                        Err(err) => {
                            let err = frame_wait_capture_failure(
                                err, Some(&baseline_capture), last_observation.as_ref(),
                            );
                            return self.wait_for_provider_failure(
                                tool, started_at, err, attempts, start_inst, last_observation,
                            );
                        }
                    };
                    let (matched, payload) = match frames.compare(
                        &current, min_change_ratio, channel_threshold, last_observation.as_ref(),
                    ) {
                        Ok(comparison) => comparison,
                        Err(err) => return self.wait_for_provider_failure(
                            tool, started_at, err, attempts, start_inst, last_observation,
                        ),
                    };
                    if matched && Instant::now() < deadline {
                        return self.wait_for_matched(
                            tool, started_at, condition, attempts, start_inst, payload,
                        );
                    }
                    last_observation = Some(payload);
                }
            }
            #[cfg(not(windows))]
            {
                let mut ev = JsonObject::new();
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                return failure(
                    tool,
                    started_at,
                    "provider_unavailable",
                    "frame_changed wait requires Windows.",
                    "Run on Windows 11.",
                    ev,
                    false,
                );
            }
        } else {
            #[cfg(windows)]
            let mut visual_target = screenshot::VisualWait::default();
            let mut dom_reader = dom::DomWaitReader::default();
            #[cfg(windows)]
            let mut image = vision::ImageQuery::new(&query);
            let mut uia_reader = uia::WaitReader::default();
            let state = match condition {
                "uia_toggle_state" => Some((uia::StateProperty::Toggle, json!(expected_toggle_state))),
                "uia_expansion_state" => Some((uia::StateProperty::Expansion, json!(expected_expansion_state))),
                "uia_range_value" => Some((uia::StateProperty::RangeValue, range_bounds.clone())),
                "uia_value_equals" => Some((uia::StateProperty::ValueEquals, json!(true))),
                _ => boolean_wait_state(condition).map(|(property, expected)| (property, json!(expected))),
            };
            loop {
                if let Err(err) = pacer.begin_observation() {
                    return self.wait_for_provider_failure(
                        tool, started_at, err, attempts, start_inst, last_observation,
                    );
                }
                attempts += 1;
                let mut observation = match condition {
                    #[cfg(windows)]
                    "text_present" | "text_absent" => ocr::ocr_find_with_target(
                        &query, screenshot::VisualCapture::Wait(&mut visual_target),
                    ),
                    #[cfg(windows)]
                    "image_present" | "image_absent" => image.find(screenshot::VisualCapture::Wait(&mut visual_target)),
                    #[cfg(not(windows))]
                    "text_present" | "text_absent" => ocr::ocr_find_in_window(&query),
                    #[cfg(not(windows))]
                    "image_present" | "image_absent" => vision::image_find_in_window(&query),
                    // The pacing interval must not truncate an otherwise complete UIA read.
                    // Keep the per-read budget fixed near the wait deadline; check the overall
                    // deadline after the synchronous read, without claiming a late match.
                    "uia_present" | "uia_absent" => uia_reader.find(&query, timeout_ms.min(800))
                        .and_then(uia_wait_observation),
                    "window_present" | "window_absent" => find_matching_window(&query),
                    "dom_present" | "dom_absent" => dom_reader.read(&self.env, &query, deadline.saturating_duration_since(Instant::now())),
                    "dom_value_equals" => dom_reader.value_equals(&self.env, &query, expected_value, deadline.saturating_duration_since(Instant::now())),
                    "dom_expansion_state" => dom_reader.expansion_state(&self.env, &query, deadline.saturating_duration_since(Instant::now())),
                    "dom_enabled" | "dom_disabled" => dom_reader.enabled_state(&self.env, &query, deadline.saturating_duration_since(Instant::now())),
                    "uia_value_equals" => uia_reader.value_equals(&query, expected_value, timeout_ms.min(800))
                        .and_then(uia_wait_observation),
                    _ => {
                        let Some((property, _)) = &state else {
                            return self.validation_failure(tool, started_at, "Unsupported wait condition provider.");
                        };
                        uia_reader.read(*property, &query, timeout_ms.min(800)).and_then(uia_wait_observation)
                    }
                };
                if condition == "uia_toggle_state" {
                    let payload = match &mut observation {
                        Ok(payload) => payload,
                        Err(error) => &mut error.payload,
                    };
                    payload.insert("expectedToggleState".to_string(), json!(expected_toggle_state));
                }
                if matches!(condition, "uia_expansion_state" | "dom_expansion_state") {
                    let payload = match &mut observation {
                        Ok(payload) => payload,
                        Err(error) => &mut error.payload,
                    };
                    payload.insert("expectedExpansionState".to_string(), json!(expected_expansion_state));
                }
                if condition == "uia_range_value" {
                    let payload = match &mut observation {
                        Ok(payload) => payload,
                        Err(error) => &mut error.payload,
                    };
                    payload.extend(range_bounds.as_object().unwrap().clone());
                }
                #[cfg(windows)]
                if native_wait_condition(condition) {
                    pacer.record_uia_sample(&observation);
                }
                #[cfg(windows)]
                let observation = if matches!(
                    condition, "text_present" | "text_absent" | "image_present" | "image_absent",
                ) && !window_hash.trim().is_empty() {
                    retain_visual_wait_observation(last_observation.as_ref(), observation)
                } else {
                    observation
                };
                let evaluated = if dom_wait_condition(condition) {
                    evaluate_dom_wait_observation(condition, observation)
                } else if let Some((property, expected)) = &state {
                    evaluate_state_observation(*property, expected, observation)
                } else {
                    evaluate_presence_observation(condition, observation)
                };
                let (matched, payload) = match evaluated {
                    Ok(evaluated) => evaluated,
                    Err(err) => return self.wait_for_provider_failure(
                        tool, started_at, err, attempts, start_inst, last_observation,
                    ),
                };
                last_observation = Some(payload.clone());
                if let Err(err) = pacer.ensure_active() {
                    return self.wait_for_provider_failure(
                        tool, started_at, err, attempts, start_inst, last_observation,
                    );
                }
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                if matched {
                    return self.wait_for_matched(
                        tool, started_at, condition, attempts, start_inst, payload,
                    );
                }
                match pacer.wait(deadline) {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(err) => return self.wait_for_provider_failure(
                        tool, started_at, err, attempts, start_inst, last_observation,
                    ),
                }
            }
        }

        let mut ev = JsonObject::new();
        ev.insert("condition".to_string(), json!(condition));
        ev.insert("attempts".to_string(), json!(attempts));
        ev.insert(
            "elapsedMs".to_string(),
            json!(start_inst.elapsed().as_millis() as u64),
        );
        ev.insert("matched".to_string(), json!(false));
        ev.insert("conditionVerified".to_string(), json!(false));
        ev.insert("verified".to_string(), json!(false));
        if let Some(observation) = last_observation {
            copy_observation_evidence(&observation, &mut ev);
            ev.insert("lastObservation".to_string(), json!(observation));
        }
        ev.insert("observationStatus".to_string(), json!("timed_out"));
        ev.insert("nativeRuntime".to_string(), json!("rust"));
        failure(
            tool,
            started_at,
            "timeout",
            format!("Timed out after {timeout_ms}ms waiting for condition={condition}."),
            "Increase timeoutMs, adjust query/minChangeRatio, or inspect the target window.",
            ev,
            true,
        )
    }

    fn wait_for_matched(
        &self, tool: &ToolDefinition, started_at: i64, condition: &str,
        attempts: u64, start: Instant, payload: JsonObject,
    ) -> JsonObject {
        let mut data = JsonObject::new();
        let mut evidence = JsonObject::new();
        for destination in [&mut data, &mut evidence] {
            copy_observation_evidence(&payload, destination);
            destination.insert("condition".to_string(), json!(condition));
            destination.insert("matched".to_string(), json!(true));
            destination.insert("conditionVerified".to_string(), json!(true));
            destination.insert("verified".to_string(), json!(false));
            destination.insert("observationStatus".to_string(), json!("condition_met"));
            destination.insert("attempts".to_string(), json!(attempts));
            destination.insert("elapsedMs".to_string(), json!(start.elapsed().as_millis() as u64));
        }
        if let Some(target) = payload.get("target").and_then(Value::as_object).cloned() {
            if let Some(tid) = target.get("targetId").and_then(Value::as_str) {
                self.set_target(tid.to_string(), target.clone());
                data.insert("targetId".to_string(), json!(tid));
            }
            data.insert("target".to_string(), json!(target));
        }
        for key in ["window", "score"] {
            if let Some(value) = payload.get(key) {
                data.insert(key.to_string(), value.clone());
            }
        }
        data.insert("lastObservation".to_string(), json!(payload));
        evidence.insert("nativeRuntime".to_string(), json!("rust"));
        success(tool, started_at, data, evidence)
    }

    fn wait_for_provider_failure(
        &self, tool: &ToolDefinition, started_at: i64, mut err: crate::providers::ProviderError,
        attempts: u64, start: Instant, last: Option<JsonObject>,
    ) -> JsonObject {
        err.payload.insert("matched".to_string(), json!(false));
        err.payload.insert("conditionVerified".to_string(), json!(false));
        err.payload.insert("verified".to_string(), json!(false));
        err.payload.insert("attempts".to_string(), json!(attempts));
        err.payload.insert("elapsedMs".to_string(), json!(start.elapsed().as_millis() as u64));
        if let Some(last) = last {
            err.payload.insert("lastObservation".to_string(), json!(last));
        }
        let next_action = match err.payload.get("degradedReason").and_then(Value::as_str) {
            Some("image_match_budget_exceeded") => vision::IMAGE_MATCH_BUDGET_NEXT_ACTION,
            Some("image_template_does_not_fit") => vision::IMAGE_TEMPLATE_FIT_NEXT_ACTION,
            Some("capture_region_out_of_bounds") => "Choose a query.region that fits inside the captured frame throughout the wait.",
            _ => "Inspect the provider and target state; an unavailable target or incomplete observation does not establish content absence.",
        };
        self.windows_provider_failure(tool, started_at, &err, next_action)
    }

    pub(super) fn window_isolation(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        self.window_isolation_with_discover(
            tool,
            started_at,
            args,
            dom::discover_loopback_cdp_endpoints,
        )
    }

    fn window_isolation_validation_failure(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        input_path: &str,
        message: &str,
    ) -> JsonObject {
        let mut res = self.validation_failure(tool, started_at, message);
        if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
            ev.insert("inputPath".to_string(), json!(input_path));
            ev.insert("route".to_string(), json!("none"));
            ev.insert("cdpDiscoveryAttempted".to_string(), json!(false));
            ev.insert("dispatched".to_string(), json!(false));
            ev.insert("dispatchPrimitiveAttempts".to_string(), json!(0));
            ev.insert("dispatchPrimitiveAcknowledgements".to_string(), json!(0));
            ev.insert("minimizedWakeAttempted".to_string(), json!(false));
            ev.insert("verified".to_string(), json!(false));
        }
        res
    }

    fn window_isolation_with_discover(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
        discover_cdp: impl FnOnce(&[u16], Duration) -> Vec<JsonObject>,
    ) -> JsonObject {
        let action = match args.get("action") {
            None => "inspect",
            Some(Value::String(raw)) => raw.trim(),
            Some(_) => {
                return self.window_isolation_validation_failure(
                    tool,
                    started_at,
                    "$.action",
                    "window.isolation action must be inspect, capability_matrix, discover_cdp, or move_to_desktop.",
                );
            }
        };

        match action {
            "capability_matrix" => {
                let mut data = JsonObject::new();
                data.insert("action".to_string(), json!("capability_matrix"));
                data.insert(
                    "matrix".to_string(),
                    Value::Object(isolation::full_capability_matrix()),
                );
                let mut ev = JsonObject::new();
                ev.insert("backgroundSafe".to_string(), json!(true));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                success(tool, started_at, data, ev)
            }
            "discover_cdp" => {
                let timeout_ms = match args.get("timeoutMs") {
                    None => 150u64,
                    Some(value) => {
                        let Some(parsed) = crate::plan::integral_json_i64(value, 50..=2000) else {
                            return self.window_isolation_validation_failure(
                                tool,
                                started_at,
                                "$.timeoutMs",
                                "window.isolation.timeoutMs must be an integer between 50 and 2000.",
                            );
                        };
                        parsed as u64
                    }
                };
                let ports: Vec<u16> = match args.get("cdpPorts") {
                    None => vec![9222, 9223, 9229, 9333],
                    Some(Value::Array(arr)) => {
                        if arr.len() > 16 {
                            return self.window_isolation_validation_failure(
                                tool,
                                started_at,
                                "$.cdpPorts",
                                "window.isolation.cdpPorts must contain at most 16 ports.",
                            );
                        }
                        let mut parsed_ports = Vec::with_capacity(arr.len());
                        for (idx, item) in arr.iter().enumerate() {
                            let Some(port) = crate::plan::integral_json_i64(item, 1..=65535) else {
                                return self.window_isolation_validation_failure(
                                    tool,
                                    started_at,
                                    &format!("$.cdpPorts[{idx}]"),
                                    "window.isolation.cdpPorts items must be integers between 1 and 65535.",
                                );
                            };
                            parsed_ports.push(port as u16);
                        }
                        if parsed_ports.is_empty() {
                            vec![9222, 9223, 9229, 9333]
                        } else {
                            parsed_ports
                        }
                    }
                    Some(_) => {
                        return self.window_isolation_validation_failure(
                            tool,
                            started_at,
                            "$.cdpPorts",
                            "window.isolation.cdpPorts must be an array of integers between 1 and 65535.",
                        );
                    }
                };
                let endpoints = discover_cdp(
                    &ports,
                    Duration::from_millis(timeout_ms),
                );
                let mut data = JsonObject::new();
                data.insert("action".to_string(), json!("discover_cdp"));
                data.insert("probedPorts".to_string(), json!(ports));
                data.insert("timeoutMs".to_string(), json!(timeout_ms));
                data.insert("count".to_string(), json!(endpoints.len()));
                data.insert(
                    "endpoints".to_string(),
                    Value::Array(endpoints.into_iter().map(Value::Object).collect()),
                );
                let mut ev = JsonObject::new();
                ev.insert("cdpDiscoveryAttempted".to_string(), json!(true));
                ev.insert("timeoutMs".to_string(), json!(timeout_ms));
                ev.insert("loopbackOnly".to_string(), json!(true));
                ev.insert("backgroundSafe".to_string(), json!(true));
                ev.insert("nonIntrusive".to_string(), json!(true));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                success(tool, started_at, data, ev)
            }
            "inspect" => {
                let window_hash = match args.get("windowHandleHash") {
                    None => None,
                    Some(Value::String(raw)) if !raw.trim().is_empty() => Some(raw.trim()),
                    Some(_) => {
                        return self.window_isolation_validation_failure(
                            tool,
                            started_at,
                            "$.windowHandleHash",
                            "window.isolation.windowHandleHash must be a non-empty string when provided.",
                        );
                    }
                };
                match window::window_isolation_inspect(window_hash) {
                    Ok(mut data) => {
                        data.insert("action".to_string(), json!("inspect"));
                        let mut ev = JsonObject::new();
                        crate::providers::action_evidence::copy_action_evidence(&data, &mut ev);
                        ev.insert("nativeRuntime".to_string(), json!("rust"));
                        success(tool, started_at, data, ev)
                    }
                    Err(err) => self.windows_provider_failure(
                        tool,
                        started_at,
                        &err,
                        "Verify windowHandleHash or pass action=capability_matrix.",
                    ),
                }
            }
            "move_to_desktop" => {
                let Some(window_hash) = args
                    .get("windowHandleHash")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return self.window_isolation_validation_failure(
                        tool,
                        started_at,
                        "$.windowHandleHash",
                        "window.isolation(action=move_to_desktop) requires windowHandleHash.",
                    );
                };
                let Some(desktop_id) = args
                    .get("desktopId")
                    .and_then(Value::as_str)
                    .and_then(isolation::parse_uuid_parts)
                else {
                    return self.window_isolation_validation_failure(
                        tool,
                        started_at,
                        "$.desktopId",
                        "window.isolation(action=move_to_desktop) requires a desktopId UUID (xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx).",
                    );
                };
                match window::move_to_parsed_desktop(window_hash, desktop_id) {
                    Ok(mut data) => {
                        data.insert("action".to_string(), json!("move_to_desktop"));
                        let mut ev = JsonObject::new();
                        crate::providers::action_evidence::copy_action_evidence(&data, &mut ev);
                        ev.insert("nativeRuntime".to_string(), json!("rust"));
                        success(tool, started_at, data, ev)
                    }
                    Err(err) => self.windows_provider_failure(
                        tool,
                        started_at,
                        &err,
                        "Check the window and desktop ID with action=inspect. Review the original HRESULT and session observations before retrying.",
                    ),
                }
            }
            _ => self.window_isolation_validation_failure(
                tool,
                started_at,
                "$.action",
                "window.isolation action must be inspect, capability_matrix, discover_cdp, or move_to_desktop.",
            ),
        }
    }
}

fn attach_wait_observation(payload: &mut JsonObject, outer: window::SessionObservation) {
    let route_safe = payload.get("backgroundSafe").and_then(Value::as_bool).unwrap_or(true);
    let provider = payload.get("providerObservation").cloned();
    let minimized_before = payload.get("windowMinimizedBefore").and_then(Value::as_bool);
    let minimized_after = payload.get("windowMinimizedAfter").and_then(Value::as_bool);
    crate::providers::action_evidence::retain_provider_observation(
        payload, outer, minimized_before, minimized_after,
    );
    if let Some(provider) = provider {
        if let Some(wait) = payload.get("providerObservation").filter(|wait| *wait != &provider).cloned() {
            payload.insert("waitObservation".to_string(), wait);
        }
        payload.insert("providerObservation".to_string(), provider);
    }
    outer.attach(payload, route_safe);
    // Native waits also report change flags. Keep them on the same endpoints as preservation.
    for (key, preserved) in [("foregroundChanged", outer.foreground_preserved), ("pointerMoved", outer.cursor_preserved)] {
        if let Some(flag) = payload.get_mut(key) {
            *flag = json!(preserved.map(|same| !same));
        }
    }
}

fn native_uia_worker_started() -> Value {
    match uia_events::registry_status().get("workerState").and_then(Value::as_str) {
        Some("running") => json!(true),
        Some("not_started" | "stopped" | "unsupported") => json!(false),
        _ => Value::Null,
    }
}

struct FrameObservation {
    composed_100ns: Option<i64>,
    window_hash: String,
    #[cfg(windows)]
    identity: Option<window::FrameIdentity>,
    observed_at: Instant,
    evidence: JsonObject,
    outcome: Result<(&'static str, String), crate::providers::ProviderError>,
}

#[cfg(windows)]
fn retain_frame_wait_capture_evidence(
    prior: Option<&JsonObject>, current: &JsonObject, payload: &mut JsonObject,
) {
    retain_wait_sequence_evidence(prior, current, payload);
    // Baselines, skipped routes and failed captures add no comparison to the sequence.
    let observed = prior.and_then(|p| p.get("visualChangeObservedDuringWait")).and_then(Value::as_bool);
    payload.insert("visualChangeObservedDuringWait".to_string(), json!(observed));
    for key in ["routeMismatchCount", "olderCompositionCount"] {
        if let Some(skipped) = prior.and_then(|p| p.get(key)) {
            payload.insert(key.to_string(), skipped.clone());
        }
    }
    payload.insert("frameWaitObservationScope".to_string(), json!("capture_samples"));
}

/// Called only for visual providers whose query fixes the same target window for every read.
#[cfg(windows)]
fn retain_visual_wait_observation(
    prior: Option<&JsonObject>,
    mut observation: Result<JsonObject, crate::providers::ProviderError>,
) -> Result<JsonObject, crate::providers::ProviderError> {
    let mut current = match &observation {
        Ok(payload) => payload.clone(),
        Err(err) => err.payload.clone(),
    };
    if let Err(err) = &observation {
        current.insert("error".to_string(), json!({ "code": err.code, "message": err.message }));
    }
    let first = prior.and_then(|prior| prior.get("firstVisualObservation")).cloned()
        .unwrap_or_else(|| json!(current));
    let stale = matches!(&observation, Err(err) if older_visual_frame(err));
    let payload = match &mut observation {
        Ok(payload) => payload,
        Err(err) => &mut err.payload,
    };
    retain_wait_sequence_evidence(prior, &current, payload);
    let skipped = prior.and_then(|p| p.get("olderCompositionCount")).and_then(Value::as_u64).unwrap_or(0);
    if stale || skipped > 0 {
        payload.insert("olderCompositionCount".into(), json!(skipped + u64::from(stale)));
    }
    // Keep the last completed read separate from a skipped or failed sample. Never
    // expose a previous target as actionable or duplicate recognized text here.
    if current.get("observationCompleted") != Some(&Value::Bool(true))
        && let Some(prior) = prior
    {
        if let Some(previous) = prior.get("lastCompletedVisualObservation") {
            payload.insert("lastCompletedVisualObservation".into(), previous.clone());
        } else if let Some(previous) = prior.get("latestVisualObservation").and_then(Value::as_object)
            && previous.get("observationCompleted") == Some(&Value::Bool(true))
        {
            let mut summary = JsonObject::new();
            for key in [
                "route", "captureRoute", "captureReliable", "wgcFrameTiming", "wgcCleanup",
                "printWindowSourceDimensions", "printWindowResampled", "observationStatus",
                "matchCount", "occurrence", "totalLines", "ocrRegion", "score", "minScore", "foregroundPreserved", "cursorPreserved",
            ] {
                if let Some(value) = previous.get(key) {
                    summary.insert(key.into(), value.clone());
                }
            }
            payload.insert("lastCompletedVisualObservation".into(), Value::Object(summary));
        }
    }
    payload.insert("visualWaitObservationScope".to_string(), json!("fixed_window_provider_samples"));
    payload.insert("firstVisualObservation".to_string(), first);
    payload.insert("latestVisualObservation".to_string(), json!(current));
    payload.insert("visualChangeObserved".to_string(), Value::Null);
    observation
}

/// Sequence fields cover sampled observations, not continuous session or window-state safety.
#[cfg(windows)]
fn retain_wait_sequence_evidence(
    prior: Option<&JsonObject>, current: &JsonObject, payload: &mut JsonObject,
) {
    // Keep per-capture acknowledgement separate from failures earlier in the wait.
    let failed = current.get("wgcCursorSettingAcknowledged").and_then(Value::as_bool) == Some(false);
    let failures = prior.and_then(|p| p.get("wgcCursorSettingFailureCount"))
        .and_then(Value::as_u64).unwrap_or(0) + u64::from(failed);
    payload.insert("wgcCursorSettingFailureCount".to_string(), json!(failures));
    let last_error = if failed {
        current.get("wgcCursorSettingError")
    } else {
        prior.and_then(|p| p.get("lastWgcCursorSettingError"))
    };
    if let Some(error) = last_error {
        payload.insert("lastWgcCursorSettingError".to_string(), error.clone());
    }
    // A successful PrintWindow sample can still carry the original WGC failure.
    let error = current.get("wgcError").and_then(Value::as_str);
    let count = prior.and_then(|p| p.get("wgcErrorCount")).and_then(Value::as_u64).unwrap_or(0);
    payload.insert("wgcErrorCount".into(), json!(count + u64::from(error.is_some())));
    if let Some(message) = error.or_else(|| prior?.get("lastWgcError")?.as_str()) {
        payload.insert("lastWgcError".into(), json!(message));
    }
    let observed_any = |samples: &[Option<bool>]| {
        if samples.contains(&Some(true)) {
            Some(true)
        } else if samples.iter().all(|sample| *sample == Some(false)) {
            Some(false)
        } else {
            None
        }
    };
    for key in ["minimizedWakeAttempted", "minimizedWakeApplied", "wokeFromMinimized"] {
        let latest = current.get(key).and_then(Value::as_bool);
        let observed = prior.map_or(latest, |prior| {
            observed_any(&[prior.get(key).and_then(Value::as_bool), latest])
        });
        payload.insert(key.to_string(), json!(observed));
    }
    let first = prior.unwrap_or(current);
    let minimized_before = first.get("windowMinimizedBefore").and_then(Value::as_bool);
    let minimized_after = current.get("windowMinimizedAfter").and_then(Value::as_bool);
    let net_change = minimized_before.zip(minimized_after).map(|(before, after)| before != after);
    let current_change = current.get("windowStateChanged").and_then(Value::as_bool);
    let change_observed = prior.map_or(current_change, |prior| {
        let previous_change = prior.get("windowStateChangeObserved")
            .or_else(|| prior.get("windowStateChanged")).and_then(Value::as_bool);
        let between_captures = prior.get("windowMinimizedAfter").and_then(Value::as_bool)
            .zip(current.get("windowMinimizedBefore").and_then(Value::as_bool))
            .map(|(before, after)| before != after);
        observed_any(&[previous_change, between_captures, current_change, net_change])
    });
    payload.insert("windowMinimizedBefore".to_string(), json!(minimized_before));
    payload.insert("windowMinimizedAfter".to_string(), json!(minimized_after));
    payload.insert("windowStateChanged".to_string(), json!(net_change));
    // A restore attempt confirms minimization. A matched readback without an attempt
    // confirms that the target was already restored when the wake helper checked it.
    let wake_sample = match current.get("minimizedWakeAttempted").and_then(Value::as_bool) {
        Some(true) => Some(true),
        Some(false) if current.get("wakeTargetIdentityPhase").and_then(Value::as_str) == Some("readback")
            && current.get("wakeTargetIdentityMatched") == Some(&Value::Bool(true)) => Some(false),
        _ => None,
    };
    let changed_during_capture = wake_sample.is_some_and(|sample| {
        [current.get("windowMinimizedBefore").and_then(Value::as_bool), minimized_after]
            .into_iter().flatten().any(|endpoint| endpoint != sample)
    });
    let change_observed = if changed_during_capture || payload.get("minimizedWakeApplied") == Some(&Value::Bool(true)) {
        Some(true)
    } else {
        change_observed
    };
    payload.insert("windowStateChangeObserved".to_string(), json!(change_observed));
    payload.insert("dispatched".to_string(), json!(false));
    payload.insert("verified".to_string(), json!(false));

    retain_wait_session_samples(prior, current, payload);

    // Keep the latest recorded wake, rather than a later capture with no wake.
    // A new failed wake must replace older success diagnostics, including missing fields.
    let wake = if current.get("minimizedWakeAttempted") == Some(&json!(true))
        || current.contains_key("wakeTargetIdentityPhase") {
        current
    } else {
        first
    };
    for key in [
        "zOrderLowered", "wakeZOrderAtBottom", "wakeZOrderAboveShell", "wakeZOrderBoundary",
        "wakeZOrderObservationScope", "wakeSettledZOrder", "wakeSettledMinimized",
        "wakeForegroundPreserved", "wakeCursorPreserved", "wakeError",
        "wakeTargetIdentityScope", "wakeTargetIdentityPhase", "wakeTargetIdentityMatched",
    ] {
        if let Some(value) = wake.get(key) {
            payload.insert(key.to_string(), value.clone());
        } else {
            payload.remove(key);
        }
    }
    // A prior sequence's attempted flag covers the whole wait. Only classify raw samples.
    if let Some(scope) = wake.get("wakeObservationScope") {
        payload.insert("wakeObservationScope".to_string(), scope.clone());
    } else if wake.get("minimizedWakeAttempted") == Some(&Value::Bool(true)) {
        payload.insert("wakeObservationScope".to_string(), json!("latest_recorded_wake_attempt"));
    } else if wake.contains_key("wakeTargetIdentityPhase") {
        payload.insert("wakeObservationScope".to_string(), json!("latest_wake_preflight"));
    }
}

#[cfg(windows)]
fn retain_wait_session_samples(
    prior: Option<&JsonObject>, current: &JsonObject, payload: &mut JsonObject,
) {
    let first = prior.unwrap_or(current);
    let route_safe = current.get("backgroundSafe") == Some(&json!(true))
        && prior.is_none_or(|prior| prior.get("backgroundSafe") == Some(&json!(true)));
    // Each attempt requires its own samples. Missing fields must not inherit prior success.
    for key in ["foregroundPreserved", "cursorPreserved"] {
        payload.insert(key.to_string(), current.get(key).cloned().unwrap_or(Value::Null));
    }
    window::SessionObservation {
        foreground_preserved: first.get("foregroundPreserved").and_then(Value::as_bool),
        cursor_preserved: first.get("cursorPreserved").and_then(Value::as_bool),
    }.attach_with_prior(payload, route_safe);
}

#[cfg(windows)]
fn frame_wait_capture_failure(
    mut err: crate::providers::ProviderError, baseline: Option<&JsonObject>,
    prior: Option<&JsonObject>,
) -> crate::providers::ProviderError {
    let current = err.payload.clone();
    let mut after_capture = current.clone();
    after_capture.insert("error".to_string(), json!({ "code": err.code, "message": err.message }));
    err.payload.insert("afterCapture".to_string(), json!(after_capture));
    if let Some(baseline) = baseline {
        err.payload.insert("beforeCapture".to_string(), json!(baseline));
    }
    retain_frame_wait_capture_evidence(prior, &current, &mut err.payload);
    err.payload.insert("observationCompleted".to_string(), json!(false));
    err.payload.insert("observationStatus".to_string(), json!("unavailable"));
    err.payload.insert("visualChangeObserved".to_string(), Value::Null);
    err
}

#[cfg(windows)]
struct FrameWait<'a> {
    baseline: &'a screenshot::InMemoryFrame,
    region: Option<screenshot::CaptureRegion>,
    latest_composition: Option<i64>,
}

#[cfg(windows)]
impl<'a> FrameWait<'a> {
    fn begin(
        baseline: &'a screenshot::InMemoryFrame, region: Option<screenshot::CaptureRegion>,
    ) -> Result<(Self, JsonObject), crate::providers::ProviderError> {
        let before = baseline.capture_evidence();
        let mut payload = JsonObject::new();
        baseline.attach_capture_evidence(&mut payload);
        retain_frame_wait_capture_evidence(None, &before, &mut payload);
        payload.insert("beforeCapture".into(), Value::Object(before));
        payload.insert("route".into(), json!("frame-diff"));
        payload.insert("observationStatus".into(), json!("baseline_captured"));
        payload.insert("observationCompleted".into(), json!(false));
        payload.insert("visualChangeObserved".into(), Value::Null);
        if let Some(region) = region {
            payload.insert("frameRegion".into(), json!(region));
            if let Err(err) = region.validate_frame(baseline) {
                return Err(Self::region_failure(err, payload));
            }
        }
        Ok((Self { baseline, region, latest_composition: baseline.composition_time_100ns() }, payload))
    }

    fn region_failure(
        mut err: crate::providers::ProviderError, mut payload: JsonObject,
    ) -> crate::providers::ProviderError {
        payload.extend(err.payload);
        payload.insert("observationCompleted".into(), json!(false));
        payload.insert("observationStatus".into(), json!("unavailable"));
        payload.insert("visualChangeObserved".into(), Value::Null);
        err.payload = payload;
        err
    }

    fn compare(
        &mut self, current: &screenshot::InMemoryFrame, min_change_ratio: f64,
        channel_threshold: u8, prior: Option<&JsonObject>,
    ) -> Result<(bool, JsonObject), crate::providers::ProviderError> {
        let baseline = self.baseline;
        let before = baseline.capture_evidence();
        let after = current.capture_evidence();
        let mut payload = JsonObject::new();
        payload.insert("route".to_string(), json!("frame-diff"));
        current.attach_capture_evidence(&mut payload);
        retain_frame_wait_capture_evidence(prior.or(Some(&before)), &after, &mut payload);
        payload.insert("beforeCapture".to_string(), json!(before));
        payload.insert("afterCapture".to_string(), json!(after));
        payload.insert("verified".to_string(), json!(false));
        if let Some(region) = self.region {
            payload.insert("frameRegion".into(), json!(region));
        }
        let stamp = current.composition_time_100ns();
        let route_mismatch = baseline.route != current.route;
        let older_composition = stamp.zip(self.latest_composition)
            .is_some_and(|(stamp, latest)| stamp < latest);
        // A different capture route blocks comparison, but WGC samples still have an order.
        self.latest_composition = self.latest_composition.max(stamp);
        if route_mismatch || older_composition {
            for (applies, counter) in [
                (route_mismatch, "routeMismatchCount"),
                (older_composition, "olderCompositionCount"),
            ] {
                if applies {
                    let skipped = payload.get(counter).and_then(Value::as_u64).unwrap_or(0);
                    payload.insert(counter.to_string(), json!(skipped + 1));
                }
            }
            payload.insert("comparisonSkippedReason".to_string(), json!(
                if route_mismatch { "capture_route_changed" } else { "older_wgc_composition" }
            ));
            payload.insert("observationCompleted".to_string(), json!(false));
            payload.insert("observationStatus".to_string(), json!("comparison_skipped"));
            for key in ["visualChangeObserved", "resized", "diff"] {
                payload.insert(key.to_string(), Value::Null);
            }
            return Ok((false, payload));
        }
        // The comparison stays anchored to the first frame even as the ordering bound advances.
        let resized = current.width != baseline.width || current.height != baseline.height;
        payload.insert("resized".to_string(), json!(resized));
        let diff = match self.region {
            Some(region) => match vision::compute_region_diff(baseline, current, region, channel_threshold) {
                Ok(diff) => Some(diff),
                Err(err) => return Err(Self::region_failure(err, payload)),
            },
            None if resized => None,
            None => Some(vision::compute_frame_diff(
                &baseline.rgba, &current.rgba, current.width, current.height, channel_threshold,
            )),
        };
        // Only a whole-frame resize qualifies without comparing pixels.
        let changed = diff.as_ref().is_none_or(|diff| diff.changed_pixels > 0);
        let matched = diff.as_ref().is_none_or(|diff| diff.changed_ratio >= min_change_ratio);
        payload.insert("observationCompleted".to_string(), json!(true));
        payload.insert("observationStatus".to_string(), json!(
            if changed { "change_observed" } else { "no_change_observed" }
        ));
        payload.insert("visualChangeObserved".to_string(), json!(changed));
        if changed || payload.get("visualChangeObservedDuringWait").is_none_or(Value::is_null) {
            payload.insert("visualChangeObservedDuringWait".to_string(), json!(changed));
        }
        let diff = diff.map(|diff| {
            let mut object = JsonObject::new();
            object.insert("channelThreshold".to_string(), json!(channel_threshold));
            object.insert("minChangeRatio".to_string(), json!(min_change_ratio));
            object.insert("changedPixels".to_string(), json!(diff.changed_pixels));
            object.insert("sampledPixels".to_string(), json!(diff.sampled_pixels));
            object.insert("changedRatio".to_string(), json!(diff.changed_ratio));
            object.insert("meanAbsDiff".to_string(), json!(diff.mean_abs_diff));
            if let Some((x, y, width, height)) = diff.changed_bounds {
                object.insert("changedBounds".to_string(), Value::Object(bounds_object(
                    x as i32, y as i32, (x + width) as i32, (y + height) as i32,
                )));
            }
            object
        });
        payload.insert("diff".to_string(), json!(diff));
        Ok((matched, payload))
    }
}

struct ClipboardChangeWait {
    since: u32,
    timeout: Duration,
    interval: Duration,
}

impl ClipboardChangeWait {
    fn run(
        self, tool: &ToolDefinition, started_at: i64,
        mut sample: impl FnMut() -> Result<u32, crate::providers::ProviderError>,
        mut elapsed: impl FnMut() -> Duration, mut sleep: impl FnMut(Duration),
    ) -> JsonObject {
        let mut attempts = 0;
        let mut observed = None;
        let mut provider_error = None;
        let mut matched = false;
        while elapsed() < self.timeout {
            attempts += 1;
            match sample() {
                Ok(sequence) => {
                    observed = Some(sequence);
                    if elapsed() >= self.timeout { break; }
                    if sequence != self.since { matched = true; break; }
                },
                Err(error) => { observed = None; provider_error = Some(error); break; },
            }
            let remaining = self.timeout.saturating_sub(elapsed());
            if remaining.is_zero() { break; }
            sleep(self.interval.min(remaining));
        }
        let mut evidence = JsonObject::new();
        mark_observation_read_skipped(&mut evidence);
        for (key, value) in [
            ("condition", json!("clipboard_changed")),
            ("sinceSequenceNumber", json!(self.since)),
            ("observedSequenceNumber", json!(observed)),
            ("sequenceObservation", json!(if observed.is_some() { "observed" } else { "unavailable" })),
            ("attempts", json!(attempts)),
            ("elapsedMs", json!(elapsed().as_millis() as u64)),
            ("matched", json!(matched)), ("conditionVerified", json!(matched)),
            ("fallbackAttempted", json!(false)), ("intrusiveFallbackRequired", json!(false)),
            ("dispatchPrimitiveAttempts", json!(0)), ("dispatchPrimitiveAcknowledgements", json!(0)),
            ("sequenceReadAttempted", json!(attempts > 0)),
            ("clipboardOpened", json!(false)), ("clipboardTextRead", json!(false)),
            ("clipboardEmptied", json!(false)), ("wroteText", json!(false)),
            ("observationCompleted", json!(observed.is_some() && provider_error.is_none())),
            ("observationStatus", json!(if matched { "condition_met" } else if provider_error.is_some() { "unavailable" } else { "timed_out" })),
        ] { evidence.insert(key.into(), value); }
        if matched { return success(tool, started_at, evidence.clone(), evidence); }
        if let Some(error) = provider_error {
            evidence.insert("degradedReason".into(), json!("clipboard_sequence_unavailable"));
            return failure(tool, started_at, &error.code, error.message,
                "Inspect clipboard access and obtain a known sequence with clipboard.get before a new wait.", evidence, false);
        }
        failure(tool, started_at, "timeout", "Timed out waiting for a clipboard sequence change.",
            "Inspect the explicitly requested copy operation; a sequence change does not prove text availability or source.", evidence, true)
    }
}

fn mark_wait_skipped(evidence: &mut JsonObject, reason: &str) {
    mark_observation_read_skipped(evidence);
    evidence.insert("degradedReason".to_string(), json!(reason));
    for key in ["matched", "conditionVerified", "fallbackAttempted", "intrusiveFallbackRequired"] {
        evidence.insert(key.to_string(), json!(false));
    }
    for key in ["attempts", "dispatchPrimitiveAttempts", "dispatchPrimitiveAcknowledgements"] {
        evidence.insert(key.to_string(), json!(0));
    }
}

fn mark_observation_read_skipped(evidence: &mut JsonObject) {
    screenshot::mark_capture_not_attempted(evidence);
    for key in ["windowRefreshApplied", "nativeEventBufferDrained", "minimizedWakeAttempted",
        "minimizedWakeApplied", "observationCompleted", "dispatched", "verified"] {
        evidence.insert(key.to_string(), json!(false));
    }
    evidence.entry("route".to_string()).or_insert_with(|| json!("none"));
    evidence.insert("observationStatus".to_string(), json!("unavailable"));
    evidence.insert("visualChangeObserved".to_string(), Value::Null);
}

fn mark_summary_failure(evidence: &mut JsonObject) {
    mark_observation_read_skipped(evidence);
    evidence.insert("windowEnumerationAttempted".into(), json!(true));
    evidence.entry("degradedReason".to_string()).or_insert_with(|| json!("window_enumeration_failed"));
}

fn mark_observation_only(payload: &mut JsonObject) {
    payload.insert("dispatched".to_string(), json!(false));
    payload.insert("verified".to_string(), json!(false));
}

fn retain_snapshot_frame(payload: &mut JsonObject, report: JsonObject) {
    payload.insert("frameObservation".to_string(), Value::Object(report));
    mark_observation_only(payload);
}

fn finish_snapshot(
    tool: &ToolDefinition, started_at: i64, mut data: JsonObject, mut evidence: JsonObject,
    frame_report: Option<JsonObject>, frame_error: Option<crate::providers::ProviderError>,
) -> JsonObject {
    attach_observation_receipts(&mut evidence, data.get("deltaEvents").and_then(Value::as_array)
        .into_iter().flatten().filter_map(Value::as_object));
    if let Some(report) = frame_report {
        copy_observation_evidence(&report, &mut data);
        copy_observation_evidence(&report, &mut evidence);
        retain_snapshot_frame(&mut data, report.clone());
        retain_snapshot_frame(&mut evidence, report);
    } else {
        mark_observation_only(&mut data);
        mark_observation_only(&mut evidence);
    }
    let Some(error) = frame_error else {
        return success(tool, started_at, data, evidence);
    };
    // A late capture failure can be discarded after the provider recorded it as unavailable.
    for (key, value) in error.payload {
        evidence.entry(key).or_insert(value);
    }
    let mut result = failure(
        tool, started_at, &error.code, error.message,
        "Inspect frameObservation for the capture failure and windowRefreshApplied for the window summary update.",
        evidence, true,
    );
    result.insert("data".to_string(), Value::Object(data));
    result
}

fn attach_snapshot_session(payload: &mut JsonObject, observation: window::SessionObservation) {
    let route_safe = payload.get("backgroundSafe").and_then(Value::as_bool).unwrap_or(true)
        && payload.get("frameObservation").is_none_or(|frame| frame.get("backgroundSafe") == Some(&Value::Bool(true)));
    observation.attach(payload, route_safe);
}

#[cfg(windows)]
fn frame_identity_for(session: &ObservationSession, hash: &str) -> Option<window::FrameIdentity> {
    session.last_frame_window_hash.as_deref().filter(|prior| prior.eq_ignore_ascii_case(hash))?;
    session.last_frame_identity
}

fn prepare_frame_observation(
    window_hash: &str, minimized_strategy: screenshot::MinimizedStrategy, previous: &ObservationSession,
) -> FrameObservation {
    #[cfg(not(windows))]
    let _ = previous;
    #[cfg(windows)]
    let mut identity = frame_identity_for(previous, window_hash);
    #[cfg(windows)]
    let captured = screenshot::capture_bound_frame(
        window_hash, screenshot::CaptureOptions { minimized_strategy, capture_cursor: false }, &mut identity,
    );
    let observed_at = Instant::now();
    #[cfg(windows)]
    let composed_100ns = captured.as_ref().ok().and_then(screenshot::InMemoryFrame::composition_time_100ns);
    #[cfg(not(windows))]
    let composed_100ns = None;
    #[cfg(windows)]
    let frame = captured.map(|frame| {
        let mut evidence = JsonObject::new();
        frame.attach_capture_evidence(&mut evidence);
        evidence.insert("route".to_string(), json!(frame.route));
        evidence.insert("width".to_string(), json!(frame.width));
        evidence.insert("height".to_string(), json!(frame.height));
        let hash = hash_rgba_frame(&frame.rgba, frame.width, frame.height);
        evidence.insert("frameHash".to_string(), json!(hash));
        (evidence, (frame.route, hash))
    });
    #[cfg(not(windows))]
    let frame: Result<(JsonObject, (&'static str, String)), crate::providers::ProviderError> = Err(
        crate::providers::ProviderError::unavailable("Frame observation requires Windows."),
    );
    let (mut evidence, outcome) = match frame {
        Ok((evidence, baseline)) => (evidence, Ok(baseline)),
        Err(err) => {
            let mut evidence = err.payload.clone();
            evidence.insert("captureReliable".to_string(), json!(false));
            evidence.insert("observationCompleted".to_string(), json!(false));
            evidence.insert("observationStatus".to_string(), json!("unavailable"));
            evidence.insert("error".to_string(), json!({ "code": err.code, "message": err.message }));
            (evidence, Err(err))
        }
    };
    #[cfg(not(windows))]
    evidence.insert("minimizedStrategy".to_string(), json!(minimized_strategy.as_str()));
    evidence.insert("windowHandleHash".to_string(), json!(window_hash));
    evidence.insert("timestampMs".to_string(), json!(now_ms()));
    evidence.insert("dispatched".to_string(), json!(false));
    evidence.insert("verified".to_string(), json!(false));
    FrameObservation {
        window_hash: window_hash.to_string(), observed_at, composed_100ns, evidence, outcome,
        #[cfg(windows)]
        identity,
    }
}

fn apply_frame_observation(
    session: &mut ObservationSession, prepared: &FrameObservation,
) -> (JsonObject, Option<JsonObject>) {
    // Count each sample once, including late results. A fallback belongs to the same attempt.
    session.screenshots_started = session.screenshots_started.saturating_add(1);
    match prepared.evidence.get("captureAttempted").and_then(Value::as_bool) {
        Some(true) => session.capture_attempts = session.capture_attempts.saturating_add(1),
        Some(false) => {}
        None => session.capture_attempts_unknown = session.capture_attempts_unknown.saturating_add(1),
    }
    let mut report = prepared.evidence.clone();
    let same_window = session.last_frame_window_hash.as_deref()
        .is_some_and(|hash| hash.eq_ignore_ascii_case(&prepared.window_hash));
    // A concurrent snapshot can establish a different baseline while capture runs outside the lock.
    #[cfg(windows)]
    let same_identity = prepared.identity.is_some() && session.last_frame_identity == prepared.identity;
    #[cfg(not(windows))]
    let same_identity = true;
    let same_target = same_window && same_identity;
    let earlier_composition = same_target && matches!(&prepared.outcome, Ok(("wgc-d3d11", _)))
        && prepared.composed_100ns.zip(session.last_frame_composed_100ns).is_some_and(|(new, prior)| new < prior);
    // A failed sample cannot invalidate a baseline established for another identity while it ran.
    let mismatched_failure = same_window && !same_identity && session.last_frame_hash.is_some()
        && prepared.outcome.is_err();
    if mismatched_failure || earlier_composition
        || session.last_frame_observed_at.is_some_and(|latest| prepared.observed_at < latest) {
        report.insert("observationStatus".to_string(), json!("stale_observation"));
        report.insert("observationCompleted".to_string(), json!(false));
        report.insert("baselineUnchanged".to_string(), json!(true));
        report.insert("visualChangeObserved".to_string(), Value::Null);
        let reason = if mismatched_failure {
            "frame_identity_does_not_match_baseline"
        } else if earlier_composition {
            "older_wgc_composition"
        } else {
            "newer_frame_observation_already_applied"
        };
        report.insert("discardedReason".to_string(), json!(reason));
        let mut event = report.clone();
        event.insert("type".to_string(), json!("frame_observation_discarded"));
        return (report, Some(event));
    }
    session.last_frame_observed_at = Some(prepared.observed_at);
    let (status, event_type, changed) = match &prepared.outcome {
        Err(_) => {
            let reset = same_window && session.last_frame_hash.take().is_some();
            if same_window {
                session.last_frame_window_hash = None;
                session.last_frame_route = None;
                session.last_frame_composed_100ns = None;
                #[cfg(windows)]
                { session.last_frame_identity = None; }
            }
            report.insert("baselineReset".to_string(), json!(reset));
            ("unavailable", Some("frame_capture_failed"), None)
        }
        Ok((route, hash)) => {
            let same_route = session.last_frame_route == Some(*route);
            if same_window && (!same_identity || !same_route) && session.last_frame_hash.is_some() {
                report.insert("baselineReset".to_string(), json!(true));
                let reason = if same_identity { "capture_route_changed" } else { "visual_target_identity_changed" };
                report.insert("baselineResetReason".to_string(), json!(reason));
                report.insert("previousCaptureRoute".to_string(), json!(session.last_frame_route));
            }
            let has_baseline = same_target && same_route && session.last_frame_hash.is_some();
            let changed = has_baseline && session.last_frame_hash.as_ref() != Some(hash);
            session.last_frame_window_hash = Some(prepared.window_hash.clone());
            session.last_frame_route = Some(*route);
            // Fallback and untimed frames change pixels, not the target's WGC ordering bound.
            if !same_target || prepared.composed_100ns.is_some() {
                session.last_frame_composed_100ns = prepared.composed_100ns;
            }
            #[cfg(windows)]
            { session.last_frame_identity = prepared.identity; }
            session.last_frame_hash = Some(hash.clone());
            if !has_baseline {
                ("baseline_established", Some("frame_baseline_established"), None)
            } else if changed {
                ("change_observed", Some("frame_changed"), Some(true))
            } else {
                ("no_change_observed", None, Some(false))
            }
        }
    };
    report.insert("observationStatus".to_string(), json!(status));
    report.insert("observationCompleted".to_string(), json!(prepared.outcome.is_ok()));
    report.insert("visualChangeObserved".to_string(), json!(changed));
    let event = event_type.map(|event_type| {
        let mut event = report.clone();
        event.insert("type".to_string(), json!(event_type));
        event
    });
    (report, event)
}

fn attach_native_drain_status(
    data: &mut JsonObject,
    evidence: &mut JsonObject,
    status: JsonObject,
) {
    data.insert("nativeUiaEvents".into(), Value::Object(status.clone()));
    evidence.insert("nativeUiaEvents".into(), Value::Object(status));
    data.insert("nativeEventRoute".into(), json!("uia-native-events"));
    evidence.insert("nativeEventRoute".into(), json!("uia-native-events"));
    evidence.insert("nativeEventBufferDrained".into(), json!(true));
}

struct EventPage {
    cursor: usize,
    events: Vec<JsonObject>,
    total: usize,
    dropped: usize,
    buffer_size: usize,
    window_summary_complete: bool,
    active_window_hash: Option<String>,
}

impl EventPage {
    fn read(session: &ObservationSession, requested_cursor: usize, limit: usize) -> Self {
        let (cursor, events) = observation_event_page(session, requested_cursor, limit);
        Self {
            cursor,
            events: events.to_vec(),
            total: session.cursor,
            dropped: session.dropped_events,
            buffer_size: session.events.len(),
            window_summary_complete: session.window_summary_complete,
            active_window_hash: session.active_window_hash.clone(),
        }
    }
}

fn observation_event_page(
    session: &ObservationSession, requested_cursor: usize, limit: usize,
) -> (usize, &[JsonObject]) {
    let cursor = requested_cursor.max(session.dropped_events).min(session.cursor);
    let start = cursor.saturating_sub(session.dropped_events);
    let end = start.saturating_add(limit).min(session.events.len());
    (cursor, &session.events[start..end])
}

// Object keys preserve the original event sequence when summary mode drops arrays.
fn attach_observation_receipts<'a>(payload: &mut JsonObject, events: impl Iterator<Item = &'a JsonObject>) {
    let mut windows = JsonObject::new();
    let mut signals = JsonObject::new();
    for event in events {
        let Some(seq) = event.get("seq").and_then(Value::as_u64) else { continue };
        let Some(kind) = event.get("type").and_then(Value::as_str) else { continue };
        let receipts = match kind {
            "uia_property_changed" | "uia_structure_changed" => &mut signals,
            "active_window_changed" | "active_window_observed" | "active_window_unavailable"
            | "window_opened" | "window_observed" | "window_closed" | "window_title_changed"
            | "window_minimized_changed" | "window_bounds_changed" | "window_bounds_observed"
            | "window_bounds_unavailable" | "window_observation_discarded"
            | "window_observation_unavailable" => &mut windows,
            _ => continue,
        };
        receipts.insert(seq.to_string(), Value::Object(event.clone()));
    }
    if !windows.is_empty() {
        payload.insert("windowReceipts".to_string(), Value::Object(windows));
    }
    if !signals.is_empty() {
        payload.insert("nativeUiaReceipts".to_string(), Value::Object(signals));
    }
}

fn attach_frame_event_receipts<'a>(payload: &mut JsonObject, events: impl Iterator<Item = &'a JsonObject>) {
    let receipts: JsonObject = events.filter_map(frame_event_receipt).collect();
    if !receipts.is_empty() {
        payload.insert("frameReceipts".to_string(), Value::Object(receipts));
    }
}

fn frame_event_receipt(event: &JsonObject) -> Option<(String, Value)> {
    match event.get("type")?.as_str()? {
        "frame_baseline_established" | "frame_changed" | "frame_capture_failed" | "frame_observation_discarded" => {}
        _ => return None,
    }
    let seq = event.get("seq")?.as_u64()?;
    let mut receipt = JsonObject::new();
    copy_observation_evidence(event, &mut receipt);
    for key in ["type", "timestampMs", "windowHandleHash", "error"] {
        if let Some(value) = event.get(key) {
            receipt.insert(key.to_string(), value.clone());
        }
    }
    Some((seq.to_string(), Value::Object(receipt)))
}

fn copy_observation_evidence(source: &JsonObject, destination: &mut JsonObject) {
    screenshot::copy_capture_evidence(source, destination);
    for key in [
        "route", "requestedIndex", "uiaSearchTiming", "searchComplete", "visitedNodes", "maxDepthReached", "truncated",
        "found", "domPageMatched", "domPageIdentityMatched", "domEvaluateAttempted", "domEvaluateResultReceived",
        "observationCompleted",
        "truncationReason", "providerReadError", "enumerationScope", "enumerationComplete", "requestedProcessId", "windowMatchCount",
        "beforeCapture", "afterCapture", "visualChangeObserved", "visualChangeObservedDuringWait",
        "resized", "diff", "frameRegion", "imageMatch",
        "baselineReset", "baselineResetReason", "previousCaptureRoute", "baselineUnchanged", "discardedReason",
        "visualTargetIdentityScope", "visualTargetIdentityPhase", "visualTargetIdentityMatched",
        "expectedToggleState", "toggleState", "toggleStateObservation",
        "expectedExpansionState", "expansionState", "expansionStateObservation",
        "minimumRangeValue", "maximumRangeValue", "rangeValue", "rangeValueObservation",
        "valueMatches", "valueObservation",
        "isEnabled", "enabledObservation", "isOffscreen", "offscreenObservation", "isSelected", "selectedObservation",
        "uiaStateIdentityScope", "uiaStateIdentityPhase", "uiaStateIdentityMatched",
        "captureError", "captureDegradedReason",
        "comparisonSkippedReason", "routeMismatchCount", "olderCompositionCount",
        "wgcCursorSettingFailureCount", "lastWgcCursorSettingError", "wgcErrorCount", "lastWgcError",
        "dispatched", "verified", "windowStateChangeObserved", "frameWaitObservationScope",
        "wakeObservationScope", "visualWaitObservationScope",
        "firstVisualObservation", "latestVisualObservation", "lastCompletedVisualObservation",
    ] {
        if let Some(value) = source.get(key) {
            destination.insert(key.to_string(), value.clone());
        }
    }
}

fn uia_wait_observation(payload: JsonObject) -> Result<JsonObject, crate::providers::ProviderError> {
    let (mut payload, _, target) = super::target_tools::prepare_uia_target(payload)?;
    payload.insert("target".to_string(), Value::Object(target));
    Ok(payload)
}

fn older_visual_frame(error: &crate::providers::ProviderError) -> bool {
    error.code == "stale_observation"
        && error.payload.get("discardedReason").and_then(Value::as_str) == Some("older_wgc_composition")
}

pub(super) fn dom_wait_condition(condition: &str) -> bool {
    matches!(condition, "dom_present" | "dom_absent" | "dom_value_equals" | "dom_expansion_state" | "dom_enabled" | "dom_disabled")
}

fn evaluate_dom_wait_observation(
    condition: &str, observation: Result<JsonObject, crate::providers::ProviderError>,
) -> Result<(bool, JsonObject), crate::providers::ProviderError> {
    let payload = observation?;
    if payload.get("observationCompleted").and_then(Value::as_bool) == Some(true)
        && payload.get("searchComplete").and_then(Value::as_bool) == Some(true)
        && let Some(found) = payload.get("found").and_then(Value::as_bool)
    {
        if matches!(condition, "dom_enabled" | "dom_disabled") {
            let state = payload.get("isEnabled");
            let observation = payload.get("enabledObservation").and_then(Value::as_str);
            if state == Some(&Value::Null)
                && ((!found && observation == Some("not_found"))
                    || (found && observation == Some("not_exposed"))) {
                return Ok((false, payload));
            }
            if found && observation == Some("observed")
                && let Some(enabled) = state.and_then(Value::as_bool)
            {
                return Ok((enabled == (condition == "dom_enabled"), payload));
            }
        } else if condition == "dom_expansion_state" {
            let state = payload.get("expansionState");
            let observation = payload.get("expansionStateObservation").and_then(Value::as_str);
            if state == Some(&Value::Null)
                && ((!found && observation == Some("not_found"))
                    || (found && observation == Some("not_exposed"))) {
                return Ok((false, payload));
            }
            if found && observation == Some("observed")
                && state.and_then(Value::as_str).is_some_and(|state| matches!(state, "expanded" | "collapsed"))
                && payload.get("expectedExpansionState").and_then(Value::as_str)
                    .is_some_and(|state| matches!(state, "expanded" | "collapsed"))
            {
                return Ok((state == payload.get("expectedExpansionState"), payload));
            }
        } else if condition != "dom_value_equals" {
            return Ok((found == (condition == "dom_present"), payload));
        }
        if condition == "dom_value_equals" {
            let observation = payload.get("valueObservation").and_then(Value::as_str);
            if !found && observation == Some("not_found")
                && payload.get("valueMatches") == Some(&Value::Null)
            {
                return Ok((false, payload));
            }
            if found && observation == Some("observed")
                && let Some(matched) = payload.get("valueMatches").and_then(Value::as_bool)
            {
                return Ok((matched, payload));
            }
        }
    }
    Err(crate::providers::ProviderError::new("provider_unavailable",
        "DOM query did not return a complete condition sample.", payload))
}

fn evaluate_presence_observation(
    condition: &str, observation: Result<JsonObject, crate::providers::ProviderError>,
) -> Result<(bool, JsonObject), crate::providers::ProviderError> {
    let wants_presence = condition.ends_with("_present");
    match observation {
        Ok(payload) => Ok((wants_presence, payload)),
        Err(err) if older_visual_frame(&err)
            && matches!(condition, "text_present" | "text_absent" | "image_present" | "image_absent") =>
        {
            Ok((false, err.payload))
        }
        Err(err) if err.code == "target_not_found"
            && err.payload.get("observationCompleted").and_then(Value::as_bool) == Some(true)
            && err.payload.get("observationStatus").and_then(Value::as_str) == Some("not_found") =>
        {
            Ok((!wants_presence, err.payload))
        }
        Err(err) => Err(err),
    }
}

fn evaluate_state_observation(
    property: uia::StateProperty, expected: &Value, observation: Result<JsonObject, crate::providers::ProviderError>,
) -> Result<(bool, JsonObject), crate::providers::ProviderError> {
    match observation {
        Ok(payload) => {
            let matched = if matches!(property, uia::StateProperty::RangeValue) {
                payload.get(property.field()).and_then(Value::as_f64).filter(|value| value.is_finite())
                    .is_some_and(|value| {
                        expected.get("minimumRangeValue").and_then(Value::as_f64).is_none_or(|min| value >= min)
                            && expected.get("maximumRangeValue").and_then(Value::as_f64).is_none_or(|max| value <= max)
                    })
            } else {
                payload.get(property.field()) == Some(expected)
            };
            Ok((matched, payload))
        }
        Err(err) if err.code == "target_not_found"
            && err.payload.get("observationCompleted").and_then(Value::as_bool) == Some(true)
            && err.payload.get("observationStatus").and_then(Value::as_str) == Some("not_found") =>
        {
            Ok((false, err.payload))
        }
        Err(err) => Err(err),
    }
}

fn mark_window_wait_read(payload: &mut JsonObject) {
    screenshot::mark_capture_not_attempted(payload);
    for key in ["minimizedWakeAttempted", "minimizedWakeApplied", "dispatched", "verified"] {
        payload.insert(key.into(), json!(false));
    }
    payload.insert("visualChangeObserved".into(), Value::Null);
}

pub(super) fn window_process_id(value: &Value) -> Option<u32> {
    value.as_f64()
        .filter(|n| n.fract() == 0.0 && (1.0..=f64::from(u32::MAX)).contains(n))
        .map(|n| n as u32)
}

fn find_matching_window(query: &JsonObject) -> Result<JsonObject, crate::providers::ProviderError> {
    let process_id = query.get("processId").and_then(window_process_id);
    let list = match query.get("windowHandleHash").and_then(Value::as_str) {
        Some(hash) => window::window_list_by_hash(hash),
        None => window::window_wait_candidates(
            window::TitleFilter::from_query(query), process_id, query.get("className").and_then(Value::as_str),
            query.get("processName").and_then(Value::as_str),
        ),
    }.map_err(|mut error| {
        mark_window_wait_read(&mut error.payload);
        if let Some(pid) = process_id {
            error.payload.insert("requestedProcessId".into(), json!(pid));
        }
        error
    })?;
    match_window_list(query, &list)
}

fn match_window_list(query: &JsonObject, list: &JsonObject) -> Result<JsonObject, crate::providers::ProviderError> {
    let target_hash = query.get("windowHandleHash").and_then(Value::as_str).map(|hash| hash.trim().to_ascii_lowercase());
    let windows = list.get("windows").and_then(Value::as_array).ok_or_else(||
        crate::providers::ProviderError::unavailable("Window list did not contain an array of windows."))?;
    let title_filter = window::TitleFilter::from_query(query);
    let class_name = query.get("className").and_then(Value::as_str);
    let process_name = query.get("processName").and_then(Value::as_str);
    let process_id = query.get("processId").and_then(window_process_id);

    let enumerated = list.get("observationCompleted").and_then(Value::as_bool) == Some(true);
    let mut matched = None;
    let mut match_count = 0usize;
    let mut unreadable = None;
    for item in windows {
        let Some(obj) = item.as_object() else {
            continue;
        };
        if let Some(ref h) = target_hash
            && obj
                .get("windowHandleHash")
                .or_else(|| obj.get("handleHash"))
                .and_then(Value::as_str)
                != Some(h.as_str())
        {
            continue;
        }
        // Only retain an unknown selector when no other field rules out this candidate.
        let mut missing = None;
        if let Some(ref filter) = title_filter {
            match obj.get("title").and_then(Value::as_str)
                .filter(|_| obj.get("titleReadComplete") != Some(&Value::Bool(false))) {
                Some(title) if !filter.matches(title) => continue,
                None => missing = Some(("window_title_unavailable", "title")),
                _ => {}
            }
        }
        if let Some(cls) = class_name {
            match obj.get("className").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                Some(actual) if actual != cls => continue,
                None => { missing.get_or_insert(("window_class_name_unavailable", "class name")); }
                _ => {}
            }
        }
        if let Some(proc_needle) = process_name {
            match obj.get("processName").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                Some(actual) if !actual.eq_ignore_ascii_case(proc_needle) => continue,
                None => { missing.get_or_insert(("window_process_name_unavailable", "process name")); }
                _ => {}
            }
        }
        if let Some(pid) = process_id {
            match obj.get("processId").and_then(window_process_id) {
                Some(actual) if actual != pid => continue,
                None => { missing.get_or_insert(("window_process_id_unavailable", "process ID")); }
                _ => {}
            }
        }
        if let Some(field) = missing {
            unreadable.get_or_insert(field);
        } else {
            matched.get_or_insert(item);
            match_count += 1;
        }
        // A hit establishes presence, but a later unreadable candidate can still
        // change searchComplete. Stop only when both outcomes are settled.
        if matched.is_some() && (!enumerated || unreadable.is_some()) {
            break;
        }
    }
    let complete = enumerated && unreadable.is_none();
    let mut payload = JsonObject::new();
    mark_window_wait_read(&mut payload);
    if let Some(pid) = process_id {
        payload.insert("requestedProcessId".into(), json!(pid));
    }
    payload.insert("enumerationComplete".into(), json!(enumerated));
    for key in ["route", "windowHandleHash", "count", "truncated", "enumerationScope"] {
        if let Some(value) = list.get(key) {
            payload.insert(key.to_string(), value.clone());
        }
    }
    payload.insert("searchComplete".to_string(), json!(complete));
    // count describes the candidate page, not the number satisfying every selector.
    if complete {
        payload.insert("windowMatchCount".into(), json!(match_count));
    }
    payload.insert("observationCompleted".to_string(), json!(matched.is_some() || complete));
    if let Some(window) = matched {
        payload.insert("window".to_string(), window.clone());
        payload.insert("observationStatus".to_string(), json!("found"));
        Ok(payload)
    } else {
        let message = if let Some((reason, field)) = unreadable {
            payload.insert("degradedReason".into(), json!(reason));
            format!("A matching candidate's {field} could not be read.")
        } else if complete {
            "No visible top-level window matched the query.".to_string()
        } else {
            "Window enumeration reached its limit before absence could be established.".to_string()
        };
        payload.insert("observationStatus".to_string(), json!(if complete { "not_found" } else { "incomplete" }));
        Err(crate::providers::ProviderError::new(
            if complete { "target_not_found" } else { "provider_unavailable" },
            message,
            payload,
        ))
    }
}

struct WindowSummary {
    windows: Vec<JsonObject>,
    complete: bool,
}

fn collect_lightweight_window_summary(limit: usize) -> Result<WindowSummary, crate::providers::ProviderError> {
    summarize_window_list(&window::window_list(limit, false)?)
}

fn summarize_window_list(list: &JsonObject) -> Result<WindowSummary, crate::providers::ProviderError> {
    let windows = list.get("windows").and_then(Value::as_array).ok_or_else(||
        crate::providers::ProviderError::unavailable("Window list did not contain an array of windows."))?;
    let summaries = windows
        .iter()
        .map(|window| {
            let w = window.as_object().ok_or_else(||
                crate::providers::ProviderError::unavailable("Window list contained a non-object entry."))?;
            let hash = w.get("windowHandleHash").or_else(|| w.get("handleHash"))
                .and_then(Value::as_str).filter(|hash| !hash.is_empty()).ok_or_else(||
                    crate::providers::ProviderError::unavailable("Window list entry did not contain a handle hash."))?;
            let mut summary = JsonObject::new();
            summary.insert("windowHandleHash".to_string(), json!(hash));
            for key in [
                "title",
                "processName",
                "className",
                "uiFramework",
                "minimized",
                "bounds",
                "geometryComplete",
                "geometryErrors",
                "geometryCoordinateSpace",
            ] {
                if let Some(v) = w.get(key) {
                    summary.insert(key.to_string(), v.clone());
                }
            }
            Ok(summary)
        })
        .collect::<Result<Vec<_>, crate::providers::ProviderError>>()?;
    Ok(WindowSummary {
        windows: summaries,
        complete: list.get("observationCompleted").and_then(Value::as_bool) == Some(true),
    })
}

fn refresh_window_summary(
    session: &mut ObservationSession, current: WindowSummary, active: Option<String>, sampled_at: i64,
    observed_at: Instant,
) -> (Vec<JsonObject>, bool) {
    if session.last_window_observed_at.is_some_and(|latest| observed_at < latest) {
        let mut event = JsonObject::new();
        event.insert("type".to_string(), json!("window_observation_discarded"));
        event.insert("timestampMs".to_string(), json!(sampled_at));
        event.insert("discardedReason".to_string(), json!("newer_window_summary_already_applied"));
        event.insert("windowSummaryComplete".to_string(), json!(current.complete));
        event.insert("verified".to_string(), json!(false));
        return (vec![event], false);
    }
    let events = diff_window_summaries(
        &session.window_summary, &current.windows,
        session.window_summary_complete, current.complete,
        session.active_window_hash.as_deref(), active.as_deref(), sampled_at,
    );
    session.window_summary = current.windows;
    session.window_summary_complete = current.complete;
    session.active_window_hash = active;
    session.last_refreshed_at = sampled_at;
    session.last_window_observed_at = Some(observed_at);
    (events, true)
}

fn attach_active_window_observation(payload: &mut JsonObject, active_hash: Option<&str>) {
    payload.insert("activeWindowHash".to_string(), json!(active_hash));
    payload.insert("activeWindowObservationStatus".to_string(), json!(
        if active_hash.is_some() { "observed" } else { "unavailable" }
    ));
}

fn current_active_window_hash() -> Option<String> {
    active_window_hash(&window::window_active().ok()?)
}

fn active_window_hash(active: &JsonObject) -> Option<String> {
    active
        .get("active")
        .and_then(Value::as_object)
        .and_then(|w| w.get("windowHandleHash").or_else(|| w.get("handleHash")))
        .and_then(Value::as_str)
        .map(ToString::to_string)
}

#[cfg(windows)]
fn hash_rgba_frame(rgba: &[u8], width: u32, height: u32) -> String {
    let mut hasher = Sha256::new();
    hasher.update(width.to_le_bytes());
    hasher.update(height.to_le_bytes());
    hasher.update(rgba);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(16);
    for byte in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

pub(crate) fn diff_window_summaries(
    prev: &[JsonObject],
    curr: &[JsonObject],
    prev_complete: bool,
    curr_complete: bool,
    prev_active: Option<&str>,
    curr_active: Option<&str>,
    now: i64,
) -> Vec<JsonObject> {
    let mut events = Vec::new();

    let active_event = match (prev_active, curr_active) {
        (Some(previous), Some(current)) if previous != current => Some("active_window_changed"),
        (None, Some(_)) => Some("active_window_observed"),
        (Some(_), None) => Some("active_window_unavailable"),
        _ => None,
    };
    if let Some(event_type) = active_event {
        let mut ev = JsonObject::new();
        ev.insert("type".to_string(), json!(event_type));
        ev.insert("timestampMs".to_string(), json!(now));
        ev.insert("previousWindowHandleHash".to_string(), json!(prev_active));
        ev.insert("windowHandleHash".to_string(), json!(curr_active));
        events.push(ev);
    }

    // Batch order determines event sequence numbers and cursor page boundaries.
    fn by_handle(windows: &[JsonObject]) -> BTreeMap<&str, &JsonObject> {
        windows
            .iter()
            .filter_map(|w| Some((w.get("windowHandleHash")?.as_str()?, w)))
            .collect()
    }
    let prev_map = by_handle(prev);
    let curr_map = by_handle(curr);

    for (hash, curr_w) in &curr_map {
        match prev_map.get(hash) {
            None => {
                let mut ev = JsonObject::new();
                ev.insert("type".to_string(), json!(if prev_complete { "window_opened" } else { "window_observed" }));
                ev.insert("timestampMs".to_string(), json!(now));
                ev.insert("windowHandleHash".to_string(), json!(hash));
                if let Some(t) = curr_w.get("title") {
                    ev.insert("title".to_string(), t.clone());
                }
                if let Some(p) = curr_w.get("processName") {
                    ev.insert("processName".to_string(), p.clone());
                }
                events.push(ev);
            }
            Some(prev_w) => {
                if prev_w.get("title") != curr_w.get("title") {
                    let mut ev = JsonObject::new();
                    ev.insert("type".to_string(), json!("window_title_changed"));
                    ev.insert("timestampMs".to_string(), json!(now));
                    ev.insert("windowHandleHash".to_string(), json!(hash));
                    ev.insert("previousTitle".to_string(), prev_w.get("title").cloned().unwrap_or(Value::Null));
                    ev.insert("title".to_string(), curr_w.get("title").cloned().unwrap_or(Value::Null));
                    events.push(ev);
                }
                if prev_w.get("minimized") != curr_w.get("minimized") {
                    let mut ev = JsonObject::new();
                    ev.insert("type".to_string(), json!("window_minimized_changed"));
                    ev.insert("timestampMs".to_string(), json!(now));
                    ev.insert("windowHandleHash".to_string(), json!(hash));
                    ev.insert("minimized".to_string(), curr_w.get("minimized").cloned().unwrap_or(Value::Null));
                    events.push(ev);
                }
                let previous_bounds = prev_w.get("bounds").filter(|bounds| bounds.is_object());
                let current_bounds = curr_w.get("bounds").filter(|bounds| bounds.is_object());
                let bounds_event = match (previous_bounds, current_bounds) {
                    (Some(previous), Some(current)) if previous != current => Some("window_bounds_changed"),
                    (None, Some(_)) => Some("window_bounds_observed"),
                    (Some(_), None) => Some("window_bounds_unavailable"),
                    _ => None,
                };
                if let Some(event_type) = bounds_event {
                    let mut ev = JsonObject::new();
                    ev.insert("type".to_string(), json!(event_type));
                    ev.insert("timestampMs".to_string(), json!(now));
                    ev.insert("windowHandleHash".to_string(), json!(hash));
                    ev.insert("bounds".to_string(), current_bounds.cloned().unwrap_or(Value::Null));
                    for key in ["geometryComplete", "geometryErrors", "geometryCoordinateSpace"] {
                        if let Some(value) = curr_w.get(key) {
                            ev.insert(key.to_string(), value.clone());
                        }
                    }
                    events.push(ev);
                }
            }
        }
    }

    for (hash, prev_w) in &prev_map {
        if curr_map.contains_key(hash) {
            continue;
        }
        let mut ev = JsonObject::new();
        ev.insert("timestampMs".to_string(), json!(now));
        ev.insert("windowHandleHash".to_string(), json!(hash));
        if curr_complete {
            ev.insert("type".to_string(), json!("window_closed"));
            if let Some(t) = prev_w.get("title") {
                ev.insert("title".to_string(), t.clone());
            }
        } else {
            // The next refresh replaces the baseline; preserve this gap for later page reads.
            ev.insert("type".to_string(), json!("window_observation_unavailable"));
            ev.insert("windowSummaryComplete".to_string(), json!(false));
        }
        events.push(ev);
    }

    for event in &mut events {
        event.insert("verified".to_string(), json!(false));
        event.insert("enumerationScope".to_string(), json!("visible_titled_top_level"));
        event.insert("changeBasis".to_string(), json!("window_summary_comparison"));
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_wait_samples_until_change_and_never_accepts_late_matches() {
        for (sequences, late, ok, attempts) in [
            (vec![41, 42], false, true, 2),
            (vec![42], false, true, 1),
            (vec![41, 41, 41], false, false, 3),
            (vec![42], true, false, 1),
        ] {
            let clock = std::cell::Cell::new(Duration::ZERO);
            let mut samples = sequences.into_iter();
            let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
            let result = ClipboardChangeWait { since:41, timeout:Duration::from_millis(150), interval:Duration::from_millis(50) }
                .run(&tool, 0, || {
                    if late { clock.set(Duration::from_millis(150)); }
                    Ok(samples.next().expect("unexpected extra sample"))
                }, || clock.get(), |duration| clock.set(clock.get() + duration));
            assert_eq!(result["ok"], ok, "{result:?}");
            assert_eq!(result["evidence"]["attempts"], attempts);
            assert_eq!(result["evidence"]["conditionVerified"], ok);
            assert_eq!(result["evidence"]["sinceSequenceNumber"], 41);
            for key in ["verified", "dispatched", "captureAttempted", "clipboardOpened", "clipboardTextRead", "wroteText", "clipboardEmptied"] {
                assert_eq!(result["evidence"][key], false, "{key}: {result:?}");
            }
            if ok { assert_eq!(result["data"]["observedSequenceNumber"], 42); }
            else { assert_eq!(result["error"]["code"], "timeout"); }
        }
    }

    #[test]
    fn clipboard_wait_unknown_stops_without_counting_as_a_change() {
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        let result = ClipboardChangeWait { since:41, timeout:Duration::from_millis(150), interval:Duration::from_millis(50) }
            .run(&tool, 0, || Err(crate::providers::ProviderError::unavailable("synthetic unknown version")),
                || Duration::ZERO, |_| panic!("Unavailable sequence must stop without sleeping"));
        assert_eq!(result["ok"], false);
        assert_eq!(result["error"]["code"], "provider_unavailable");
        assert_eq!(result["evidence"]["attempts"], 1);
        assert_eq!(result["evidence"]["observedSequenceNumber"], Value::Null);
        assert_eq!(result["evidence"]["conditionVerified"], false);
        assert_eq!(result["evidence"]["observationCompleted"], false);
    }

    #[test]
    fn clipboard_wait_validates_baseline_scope_and_schema_before_sampling() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        let valid = json!({"condition":"clipboard_changed","sinceSequenceNumber":41,"timeoutMs":50,"intervalMs":50});
        assert!(crate::schema_validation::validate_against_schema(&valid, &tool.input_schema, "$").is_none());
        let schema = crate::catalog::with_mcp_response_control_properties(&tool.input_schema);
        for control in [json!({"evidenceLevel":"standard"}), json!({"maxOutputTokens":1000}),
            json!({"evidenceLevel":"debug","maxOutputTokens":1000})] {
            let mut args = valid.as_object().unwrap().clone();
            args.extend(control.as_object().unwrap().clone());
            assert!(crate::schema_validation::validate_against_schema(&json!(args), &schema, "$").is_none());
        }
        let mut cases = vec![json!({"condition":"clipboard_changed"})];
        for baseline in [json!(0), json!(-1), json!(4294967296_u64), json!(1.5), json!("41"), Value::Null] {
            let mut args = valid.clone(); args["sinceSequenceNumber"] = baseline; cases.push(args);
        }
        for field in ["query", "windowHandleHash", "sessionId", "expectedValue", "expectedToggleState", "expectedExpansionState",
            "minimumRangeValue", "maximumRangeValue", "eventFallbackMs", "minChangeRatio", "channelThreshold"] {
            let mut args = valid.clone(); args[field] = Value::Null; cases.push(args);
        }
        cases.push(json!({"condition":"window_present","sinceSequenceNumber":41,"query":{"titleExact":"fixture"}}));
        for args in cases {
            assert!(crate::schema_validation::validate_against_schema(&args, &tool.input_schema, "$").is_some(), "{args}");
            let result = runtime.observe_wait_for_dispatch(&tool, 0, args.as_object().unwrap());
            assert_eq!(result["ok"], false, "{args}: {result:?}");
            assert_eq!(result["evidence"]["attempts"], 0, "{args}: {result:?}");
            assert_eq!(result["evidence"]["dispatched"], false);
            let plan = json!({"steps":[{"tool":"observe.waitFor","arguments":args}]});
            assert!(crate::plan::build_workflow_plan_checked(plan.as_object().unwrap()).is_err(), "{plan}");
        }
    }

    #[test]
    fn dom_wait_requires_complete_boolean_samples_and_never_promotes_errors() {
        for found in [false, true] {
            for condition in ["dom_present", "dom_absent"] {
                let payload = json!({"found":found,"searchComplete":true,"observationCompleted":true}).as_object().unwrap().clone();
                assert_eq!(evaluate_dom_wait_observation(condition, Ok(payload)).unwrap().0, found == (condition == "dom_present"));
            }
        }
        for payload in [json!({"found":false}),
            json!({"found":false,"searchComplete":false,"observationCompleted":true}),
            json!({"found":false,"searchComplete":true,"observationCompleted":false}),
            json!({"found":null,"searchComplete":true,"observationCompleted":true})] {
            assert!(evaluate_dom_wait_observation("dom_absent", Ok(payload.as_object().unwrap().clone())).is_err());
        }
        let error = crate::providers::ProviderError::new("target_not_found", "page exited",
            json!({"found":false,"searchComplete":true,"observationCompleted":true}).as_object().unwrap().clone());
        assert!(evaluate_dom_wait_observation("dom_absent", Err(error)).is_err());
    }

    #[test]
    fn dom_value_wait_requires_complete_readable_comparisons() {
        let evaluate = |sample: Value| {
            let mut payload = sample.as_object().unwrap().clone();
            payload.insert("searchComplete".into(), json!(true));
            payload.insert("observationCompleted".into(), json!(true));
            evaluate_dom_wait_observation("dom_value_equals", Ok(payload))
        };
        for matched in [false, true] {
            assert_eq!(evaluate(json!({"found":true,"valueObservation":"observed","valueMatches":matched})).unwrap().0, matched);
        }
        assert!(!evaluate(json!({"found":false,"valueObservation":"not_found","valueMatches":null})).unwrap().0);
        for sample in [
            json!({"found":false,"valueMatches":true,"valueObservation":"not_found"}),
            json!({"found":true,"valueMatches":null,"valueObservation":"observed"}),
            json!({"found":true,"valueMatches":true,"valueObservation":"protected_control"}),
            json!({"found":true,"valueMatches":true}),
        ] { assert!(evaluate(sample).is_err()); }
    }

    #[test]
    fn dom_enabled_wait_requires_complete_boolean_state_and_retains_diagnostics() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        for condition in ["dom_enabled", "dom_disabled"] {
            for enabled in [false, true] {
                let payload = json!({"found":true,"searchComplete":true,"observationCompleted":true,
                    "isEnabled":enabled,"enabledObservation":"observed","dispatched":false,"verified":false});
                let (matched, retained) = evaluate_dom_wait_observation(condition, Ok(payload.as_object().unwrap().clone())).unwrap();
                assert_eq!(matched, enabled == (condition == "dom_enabled"));
                if matched {
                    let result = runtime.wait_for_matched(&tool, now_ms(), condition, 1, Instant::now(), retained);
                    for level in ["summary", "standard", "debug"] {
                        let filtered = crate::result::apply_evidence_level(result.clone(), Some(level), None);
                        assert_eq!(filtered["evidence"]["isEnabled"], enabled);
                        assert_eq!(filtered["evidence"]["enabledObservation"], "observed");
                        assert_eq!(filtered["evidence"]["conditionVerified"], true);
                        assert_eq!(filtered["evidence"]["verified"], false);
                        assert_eq!(filtered["evidence"]["dispatched"], false);
                    }
                }
            }
            for (found, observation) in [(false, "not_found"), (true, "not_exposed")] {
                let payload = json!({"found":found,"searchComplete":true,"observationCompleted":true,
                    "isEnabled":null,"enabledObservation":observation});
                assert!(!evaluate_dom_wait_observation(condition, Ok(payload.as_object().unwrap().clone())).unwrap().0);
            }
            let valid = json!({"found":true,"searchComplete":true,"observationCompleted":true,
                "isEnabled":true,"enabledObservation":"observed"});
            for (key, value) in [("found",json!(false)), ("searchComplete",json!(false)),
                ("observationCompleted",json!(false)), ("isEnabled",Value::Null),
                ("isEnabled",json!("true")), ("enabledObservation",json!("unavailable"))] {
                let mut payload = valid.clone(); payload[key] = value;
                // An unrelated comparison cannot make an invalid enabled-state sample match.
                payload["valueMatches"] = json!(true); payload["valueObservation"] = json!("observed");
                assert!(evaluate_dom_wait_observation(condition, Ok(payload.as_object().unwrap().clone())).is_err());
            }
            let error = crate::providers::ProviderError::new("target_not_found", "page exited", valid.as_object().unwrap().clone());
            assert!(evaluate_dom_wait_observation(condition, Err(error)).is_err());
        }
    }

    #[test]
    fn dom_expansion_wait_validates_state_and_scope_before_provider_access() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let valid = json!({"condition":"dom_expansion_state","expectedExpansionState":"expanded","query":{"selector":"#tree"}});
        for state in [Value::Null, json!(true), json!("partiallyExpanded"), json!("leafNode"), json!("Expanded")] {
            let mut args = valid.clone(); args["expectedExpansionState"] = state;
            let result = runtime.run_tool("observe.waitFor", &args);
            assert_eq!(result["evidence"]["inputPath"], "$.expectedExpansionState");
            assert_eq!(result["evidence"]["attempts"], 0);
        }
        let mut missing = valid.clone(); missing.as_object_mut().unwrap().remove("expectedExpansionState");
        assert_eq!(runtime.run_tool("observe.waitFor", &missing)["evidence"]["inputPath"], "$.expectedExpansionState");
        for state in ["expanded", "collapsed"] {
            let mut args = valid.clone(); args["expectedExpansionState"] = json!(state);
            assert_eq!(runtime.run_tool("observe.waitFor", &args)["error"]["code"], "capability_disabled");
        }
        for field in ["sessionId", "windowHandleHash", "expectedToggleState", "expectedValue", "minimumRangeValue"] {
            let mut args = valid.clone(); args[field] = json!("not-read");
            assert_eq!(runtime.run_tool("observe.waitFor", &args)["error"]["code"], "validation_failed");
        }
        let mut invalid = valid.clone(); invalid["query"] = json!({"windowHandleHash":"w","automationId":"tree"});
        assert_eq!(runtime.run_tool("observe.waitFor", &invalid)["error"]["code"], "validation_failed");
        assert!(runtime.state.read().unwrap().targets.is_empty());
    }

    #[test]
    fn dom_value_wait_validates_expected_value_before_provider_access() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for expected in [None, Some(Value::Null), Some(json!(false)), Some(json!("🦀".repeat(16385)))] {
            let mut args = json!({"condition":"dom_value_equals","query":{"selector":"#saved"}});
            if let Some(expected) = expected { args["expectedValue"] = expected; }
            let invalid = runtime.run_tool("observe.waitFor", &args);
            assert_eq!(invalid["evidence"]["inputPath"], "$.expectedValue");
            assert_eq!(invalid["evidence"]["attempts"], 0);
            assert!(!serde_json::to_string(&invalid).unwrap().contains("🦀"));
        }
        for expected in [String::new(), " \t".into(), "🦀".repeat(16384)] {
            let result = runtime.run_tool("observe.waitFor", &json!({
                "condition":"dom_value_equals","expectedValue":expected,"query":{"selector":"#saved"}
            }));
            assert_eq!(result["error"]["code"], "capability_disabled");
            assert_eq!(result["evidence"]["dispatched"], false);
        }
    }

    #[test]
    fn dom_wait_validates_query_scope_and_provider_gate_without_target_cache_writes() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for condition in ["dom_present","dom_absent","dom_enabled","dom_disabled"] {
            let valid = json!({"condition":condition,"query":{"selector":"#saved"}});
            let blocked = runtime.run_tool("observe.waitFor", &valid);
            assert_eq!(blocked["error"]["code"], "capability_disabled");
            for key in ["captureAttempted","minimizedWakeAttempted","dispatched","conditionVerified","verified"] {
                assert_eq!(blocked["evidence"][key], false, "{key}: {blocked:?}");
            }
            for query in [json!({}),json!({"selector":" "}),json!({"selector":true}),
                json!({"selector":"#saved","pageId":null}),json!({"selector":"#saved","unknown":true})] {
                let invalid = runtime.run_tool("observe.waitFor", &json!({"condition":condition,"query":query}));
                assert_eq!(invalid["error"]["code"], "validation_failed");
            }
            for field in ["sessionId","windowHandleHash"] {
                let mut args = valid.clone(); args[field] = json!("must-not-be-looked-up");
                let invalid = runtime.run_tool("observe.waitFor", &args);
                assert_eq!(invalid["error"]["code"], "validation_failed");
            }
            for (field, value) in [("expectedExpansionState",json!("expanded")),
                ("expectedToggleState",json!("on")), ("expectedValue",json!("")),
                ("minimumRangeValue",json!(0))] {
                let mut args = valid.clone(); args[field] = value;
                let invalid = runtime.run_tool("observe.waitFor", &args);
                assert_eq!(invalid["error"]["code"], "validation_failed");
                assert_eq!(invalid["evidence"]["attempts"], 0);
            }
        }
        assert!(runtime.state.read().unwrap().targets.is_empty());
    }

    #[test]
    fn value_wait_validates_expectation_and_control_before_session_lookup() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for value in [None, Some(Value::Null), Some(json!(true)), Some(json!(17)), Some(json!("🦀".repeat(16385)))] {
            let mut args = json!({"condition":"uia_value_equals","sessionId":"must-not-be-read"});
            if let Some(value) = value { args["expectedValue"] = value; }
            let result = runtime.run_tool("observe.waitFor", &args);
            assert_eq!(result["error"]["code"], "validation_failed");
            assert_eq!(result["evidence"]["inputPath"], "$.expectedValue");
            assert_eq!(result["evidence"]["attempts"], 0);
            assert!(!serde_json::to_string(&result).unwrap().contains("🦀"));
            for key in ["captureAttempted", "minimizedWakeAttempted", "dispatched", "conditionVerified", "verified"] {
                assert_eq!(result["evidence"][key], false);
            }
        }
        for condition in ["uia_enabled", "uia_range_value", "window_present"] {
            let mut args = json!({"condition":condition,"expectedValue":"private-value-sentinel","sessionId":"must-not-be-read"});
            if condition == "uia_range_value" { args["minimumRangeValue"] = json!(0); }
            let result = runtime.run_tool("observe.waitFor", &args);
            assert_eq!(result["evidence"]["inputPath"], "$.expectedValue");
            assert_eq!(result["evidence"]["attempts"], 0);
            assert!(!serde_json::to_string(&result).unwrap().contains("private-value-sentinel"));
        }
        for expected in ["", "  ", "🦀"] {
            let result = runtime.run_tool("observe.waitFor", &json!({
                "condition":"uia_value_equals","expectedValue":expected,"sessionId":"must-not-be-read",
                "query":{"index":0}
            }));
            assert_eq!(result["evidence"]["inputPath"], "$.query");
            assert_eq!(result["evidence"]["attempts"], 0);
        }
    }

    #[test]
    fn value_wait_retains_only_comparison_and_observation_diagnostics() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        for value in [json!(true), json!(false), Value::Null] {
            let payload = json!({"valueMatches":value,
                "valueObservation":{"readAttempted":true,"readCompleted":true,"rawState":null},
                "uiaStateIdentityMatched":true,"dispatched":false,"verified":false,"visualChangeObserved":null});
            let (matched, retained) = evaluate_state_observation(uia::StateProperty::ValueEquals, &json!(true),
                Ok(payload.as_object().unwrap().clone())).unwrap();
            assert_eq!(matched, value == json!(true));
            assert_eq!(retained, *payload.as_object().unwrap());
            if !matched { continue; }
            let result = runtime.wait_for_matched(&tool, now_ms(), "uia_value_equals", 1, Instant::now(), retained);
            for level in ["summary", "standard", "debug"] {
                let filtered = crate::result::apply_evidence_level(result.clone(), Some(level), None);
                for section in ["data", "evidence"] {
                    if section == "data" && level == "summary" { continue; }
                    assert_eq!(filtered[section]["conditionVerified"], true);
                    assert_eq!(filtered[section]["verified"], false);
                    assert_eq!(filtered[section]["dispatched"], false);
                    assert_eq!(filtered[section]["valueMatches"], true);
                    assert_eq!(filtered[section]["valueObservation"]["rawState"], Value::Null);
                    assert!(filtered[section].get("expectedValue").is_none());
                    assert!(filtered[section].get("value").is_none());
                }
            }
        }
        for (code, completed, status, can_continue) in [
            ("target_not_found", true, "not_found", true),
            ("target_not_found", false, "not_found", false),
            ("provider_unavailable", false, "unavailable", false),
            ("stale_target", false, "unavailable", false),
        ] {
            let payload = json!({"observationCompleted":completed,"observationStatus":status});
            let error = crate::providers::ProviderError::new(code, "Unreadable", payload.as_object().unwrap().clone());
            let result = evaluate_state_observation(uia::StateProperty::ValueEquals, &json!(true), Err(error));
            assert_eq!(result.is_ok(), can_continue);
            if let Ok((matched, _)) = result { assert!(!matched); }
        }
    }

    #[test]
    fn range_wait_validates_bounds_and_control_before_session_lookup() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for (bounds, field) in [
            (json!({}), "minimumRangeValue"),
            (json!({"minimumRangeValue":null}), "minimumRangeValue"),
            (json!({"minimumRangeValue":"80"}), "minimumRangeValue"),
            (json!({"maximumRangeValue":true}), "maximumRangeValue"),
            (json!({"minimumRangeValue":80,"maximumRangeValue":79}), "maximumRangeValue"),
        ] {
            let mut args = json!({"condition":"uia_range_value","sessionId":"must-not-be-read"});
            args.as_object_mut().unwrap().extend(bounds.as_object().unwrap().clone());
            let result = runtime.run_tool("observe.waitFor", &args);
            assert_eq!(result["error"]["code"], "validation_failed", "{result:?}");
            assert_eq!(result["evidence"]["inputPath"], format!("$.{field}"));
            assert_eq!(result["evidence"]["attempts"], 0);
            for key in ["captureAttempted", "minimizedWakeAttempted", "dispatched", "conditionVerified", "verified"] {
                assert_eq!(result["evidence"][key], false);
            }
        }
        for condition in ["uia_enabled", "uia_expansion_state", "window_present"] {
            let mut args = json!({"condition":condition,"minimumRangeValue":0,"sessionId":"must-not-be-read"});
            if condition == "uia_expansion_state" { args["expectedExpansionState"] = json!("expanded"); }
            let result = runtime.run_tool("observe.waitFor", &args);
            assert_eq!(result["evidence"]["inputPath"], "$.minimumRangeValue");
            assert_eq!(result["evidence"]["attempts"], 0);
        }
        let result = runtime.run_tool("observe.waitFor", &json!({
            "condition":"uia_range_value","minimumRangeValue":80,"sessionId":"must-not-be-read",
            "query":{"index":0}
        }));
        assert_eq!(result["evidence"]["inputPath"], "$.query");
        assert_eq!(result["evidence"]["attempts"], 0);
    }

    #[test]
    fn range_wait_matches_inclusive_bounds_and_retains_independent_observation() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        for (bounds, value, matched) in [
            (json!({"minimumRangeValue":80}), json!(80.0), true),
            (json!({"minimumRangeValue":80}), json!(79.999), false),
            (json!({"maximumRangeValue":-1.5}), json!(-1.5), true),
            (json!({"maximumRangeValue":-1.5}), json!(-1.49), false),
            (json!({"minimumRangeValue":0,"maximumRangeValue":1}), json!(0.5), true),
            (json!({"minimumRangeValue":0,"maximumRangeValue":0}), json!(0), true),
            (json!({"minimumRangeValue":0,"maximumRangeValue":0}), json!(0.001), false),
            (json!({"minimumRangeValue":0}), Value::Null, false),
        ] {
            let mut payload = json!({"rangeValue":value,
                "rangeValueObservation":{"readAttempted":true,"readCompleted":true,"rawState":value},
                "uiaStateIdentityMatched":true,"dispatched":false,"verified":false,"visualChangeObserved":null});
            payload.as_object_mut().unwrap().extend(bounds.as_object().unwrap().clone());
            let (actual, retained) = evaluate_state_observation(uia::StateProperty::RangeValue, &bounds,
                Ok(payload.as_object().unwrap().clone())).unwrap();
            assert_eq!(actual, matched, "{bounds}/{value}");
            if !matched { continue; }
            let result = runtime.wait_for_matched(&tool, now_ms(), "uia_range_value", 1, Instant::now(), retained);
            assert_eq!(result["ok"], true);
            for level in ["summary", "standard", "debug"] {
                let filtered = crate::result::apply_evidence_level(result.clone(), Some(level), None);
                for section in ["data", "evidence"] {
                    if section == "data" && level == "summary" {
                        assert!(!filtered.contains_key("data"));
                        continue;
                    }
                    assert_eq!(filtered[section]["conditionVerified"], true);
                    assert_eq!(filtered[section]["verified"], false);
                    assert_eq!(filtered[section]["rangeValue"], value);
                    assert_eq!(filtered[section]["rangeValueObservation"], payload["rangeValueObservation"]);
                    for key in bounds.as_object().unwrap().keys() {
                        assert_eq!(filtered[section][key], bounds[key]);
                    }
                }
            }
        }
        for (code, completed, status, can_continue) in [
            ("target_not_found", true, "not_found", true),
            ("target_not_found", false, "not_found", false),
            ("provider_unavailable", false, "unavailable", false),
            ("stale_target", false, "unavailable", false),
        ] {
            let payload = json!({"observationCompleted":completed,"observationStatus":status});
            let error = crate::providers::ProviderError::new(code, "Unreadable", payload.as_object().unwrap().clone());
            let result = evaluate_state_observation(uia::StateProperty::RangeValue, &json!({"minimumRangeValue":0}), Err(error));
            assert_eq!(result.is_ok(), can_continue);
            if let Ok((matched, _)) = result { assert!(!matched); }
        }
    }

    #[test]
    fn uia_wait_rejects_unknown_selectors_before_session_lookup() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for condition in ["uia_present", "uia_absent", "uia_toggle_state", "uia_expansion_state", "uia_enabled", "uia_disabled", "uia_onscreen", "uia_offscreen", "uia_selected", "uia_unselected"] {
            let mut args = json!({"condition":condition, "sessionId":"missing",
                "query":{"nameContains":"Save", "windowHandleHash":"fixture"}});
            if condition == "uia_toggle_state" {
                args["expectedToggleState"] = json!("on");
            }
            if condition == "uia_expansion_state" {
                args["expectedExpansionState"] = json!("expanded");
            }
            let result = runtime.run_tool("observe.waitFor", &args);
            assert_eq!(result["error"]["code"], "validation_failed");
            assert_eq!(result["evidence"]["inputPath"], "$.query.nameContains");
            assert_eq!(result["evidence"]["attempts"], 0);
            assert_eq!(result["evidence"]["conditionVerified"], false);
        }
    }

    #[test]
    fn wait_rejects_invalid_nested_hash_before_session_lookup_or_observation() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for condition in ["frame_changed", "image_absent", "text_absent", "window_absent", "uia_absent"] {
            for hash in [json!(" \t "), json!(42), Value::Null] {
                let mut args = json!({
                    "condition":condition, "query":{"windowHandleHash":hash, "minimizedStrategy":"background_wake"},
                    "evidenceLevel":"debug",
                });
                if condition == "uia_absent" {
                    args["sessionId"] = json!("missing");
                }
                let result = runtime.run_tool("observe.waitFor", &args);
                assert_eq!(result["error"]["code"], "validation_failed", "{args}");
                let evidence = &result["evidence"];
                assert_eq!(evidence["inputPath"], "$.query.windowHandleHash");
                assert_eq!(evidence["degradedReason"], "wait_window_handle_hash_invalid");
                assert_eq!(evidence["route"], "none");
                assert_eq!(evidence["attempts"], 0);
                for key in ["captureAttempted", "minimizedWakeAttempted", "dispatched", "matched", "conditionVerified", "verified"] {
                    assert_eq!(evidence[key], false, "{args}/{key}");
                }
                assert_eq!(evidence.get("visualChangeObserved"), Some(&Value::Null));
                assert!(evidence.get("foregroundPreserved").is_some());
                assert!(evidence.get("cursorPreserved").is_some());
            }
        }
    }

    #[test]
    fn toggle_wait_validates_expectation_and_scope_before_provider_or_session_lookup() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let before = uia_events::registry_status();
        for state in [None, Some(Value::Null), Some(json!(true)), Some(json!("unknown")), Some(json!(" on "))] {
            let mut args = json!({"condition":"uia_toggle_state","sessionId":"must-not-be-read"});
            if let Some(state) = state {
                args["expectedToggleState"] = state;
            }
            let result = runtime.run_tool("observe.waitFor", &args);
            assert_eq!(result["error"]["code"], "validation_failed", "{args}");
            assert_eq!(result["evidence"]["inputPath"], "$.expectedToggleState");
            assert_eq!(result["evidence"]["degradedReason"], "wait_expected_toggle_state_invalid");
            assert_eq!(result["evidence"]["attempts"], 0);
            for key in ["captureAttempted", "minimizedWakeAttempted", "dispatched", "conditionVerified", "verified"] {
                assert_eq!(result["evidence"][key], false, "{key}");
            }
        }
        for condition in ["uia_present", "uia_absent", "uia_enabled", "uia_disabled", "uia_onscreen", "uia_offscreen", "uia_selected", "uia_unselected", "window_present", "frame_changed"] {
            let result = runtime.run_tool("observe.waitFor", &json!({
                "condition":condition,"expectedToggleState":"on","sessionId":"must-not-be-read",
            }));
            assert_eq!(result["error"]["code"], "validation_failed");
            assert_eq!(result["evidence"]["degradedReason"], "wait_expected_toggle_state_unsupported");
        }
        for state in ["off", "on", "indeterminate"] {
            let result = runtime.run_tool("observe.waitFor", &json!({
                "condition":"uia_toggle_state","expectedToggleState":state,
            }));
            assert_eq!(result["error"]["code"], "validation_failed");
            assert_eq!(result["evidence"]["degradedReason"], "wait_window_handle_hash_missing");
            assert_eq!(result["evidence"]["attempts"], 0);
        }
        assert_eq!(uia_events::registry_status()["workerState"], before["workerState"]);
    }

    #[test]
    fn expansion_wait_validates_expectation_and_control_scope_before_observation() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let before = uia_events::registry_status();
        for state in [None, Some(Value::Null), Some(json!(true)), Some(json!("unknown")), Some(json!(" expanded "))] {
            let mut args = json!({"condition":"uia_expansion_state","sessionId":"must-not-be-read"});
            if let Some(state) = state {
                args["expectedExpansionState"] = state;
            }
            let result = runtime.run_tool("observe.waitFor", &args);
            assert_eq!(result["error"]["code"], "validation_failed", "{args}");
            assert_eq!(result["evidence"]["inputPath"], "$.expectedExpansionState");
            assert_eq!(result["evidence"]["degradedReason"], "wait_expected_expansion_state_invalid");
            assert_eq!(result["evidence"]["attempts"], 0);
            for key in ["captureAttempted", "minimizedWakeAttempted", "dispatched", "conditionVerified", "verified"] {
                assert_eq!(result["evidence"][key], false, "{key}");
            }
        }
        for condition in ["uia_present", "uia_absent", "uia_toggle_state", "uia_enabled", "uia_disabled", "uia_onscreen", "uia_offscreen", "uia_selected", "uia_unselected", "window_present", "frame_changed"] {
            let mut args = json!({
                "condition":condition,"expectedExpansionState":"expanded","sessionId":"must-not-be-read",
            });
            if condition == "uia_toggle_state" {
                args["expectedToggleState"] = json!("on");
            }
            let result = runtime.run_tool("observe.waitFor", &args);
            assert_eq!(result["error"]["code"], "validation_failed");
            assert_eq!(result["evidence"]["degradedReason"], "wait_expected_expansion_state_unsupported");
        }
        for state in ["collapsed", "expanded", "partiallyExpanded", "leafNode"] {
            for (mut args, path) in [
                (json!({"query":{"automationId":"tree"}}), "$.windowHandleHash"),
                (json!({"windowHandleHash":"fixture"}), "$.query"),
                (json!({"query":{"windowHandleHash":"fixture","index":0}}), "$.query"),
                (json!({"sessionId":"missing","query":{"index":1}}), "$.query"),
            ] {
                args["condition"] = json!("uia_expansion_state");
                args["expectedExpansionState"] = json!(state);
                let result = runtime.run_tool("observe.waitFor", &args);
                assert_eq!(result["error"]["code"], "validation_failed", "{result:?}");
                assert_eq!(result["evidence"]["inputPath"], path);
                assert_eq!(result["evidence"]["conditionVerified"], false);
                assert_eq!(result["evidence"]["attempts"], 0);
            }
        }
        assert_eq!(uia_events::registry_status()["workerState"], before["workerState"]);
    }

    #[test]
    fn expansion_wait_matches_all_four_states_and_retains_independent_evidence() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        for expected in ["collapsed", "expanded", "partiallyExpanded", "leafNode"] {
            for observed in ["collapsed", "expanded", "partiallyExpanded", "leafNode"] {
                let sample = json!({
                    "route":"uia","expansionState":observed,"expectedExpansionState":expected,
                    "expansionStateObservation":{"readAttempted":true,"readCompleted":true,"rawState":1,"hresult":null},
                    "uiaStateIdentityScope":"top_level_handle_thread_process_snapshots",
                    "uiaStateIdentityPhase":"after_read","uiaStateIdentityMatched":true,
                    "observationCompleted":true,"observationStatus":"state_read",
                    "dispatched":false,"verified":false,"visualChangeObserved":null,
                });
                let (matched, retained) = evaluate_state_observation(
                    uia::StateProperty::Expansion, &json!(expected), Ok(sample.as_object().unwrap().clone()),
                ).unwrap();
                assert_eq!(matched, expected == observed);
                assert_eq!(retained, *sample.as_object().unwrap());
                if !matched { continue }
                let result = runtime.wait_for_matched(&tool, now_ms(), "uia_expansion_state", 1, Instant::now(), retained);
                for level in ["standard", "summary"] {
                    let rendered = crate::result::apply_evidence_level(result.clone(), Some(level), None);
                    let evidence = &rendered["evidence"];
                    assert_eq!(evidence["conditionVerified"], true);
                    assert_eq!(evidence["verified"], false);
                    assert_eq!(evidence["dispatched"], false);
                    assert_eq!(evidence.get("visualChangeObserved"), Some(&Value::Null));
                    for key in ["expectedExpansionState", "expansionState", "expansionStateObservation",
                        "uiaStateIdentityScope", "uiaStateIdentityPhase", "uiaStateIdentityMatched"] {
                        assert_eq!(evidence[key], sample[key], "{level}/{key}");
                    }
                }
            }
        }
        let missing = json!({"observationCompleted":true,"observationStatus":"not_found","searchComplete":true});
        let error = crate::providers::ProviderError::new("target_not_found", "Missing", missing.as_object().unwrap().clone());
        assert!(!evaluate_state_observation(uia::StateProperty::Expansion, &json!("collapsed"), Err(error)).unwrap().0);
        for (code, status, completed) in [("provider_unavailable", "unavailable", false),
            ("target_not_found", "unavailable", false), ("target_not_found", "not_found", false)] {
            let payload = json!({"observationCompleted":completed,"observationStatus":status});
            let error = crate::providers::ProviderError::new(code, "Unreadable", payload.as_object().unwrap().clone());
            let retained = evaluate_state_observation(uia::StateProperty::Expansion, &json!("collapsed"), Err(error)).unwrap_err();
            assert_eq!(retained.code, code);
            assert_eq!(retained.payload, *payload.as_object().unwrap());
        }
    }

    #[cfg(windows)]
    #[test]
    fn toggle_wait_reuses_native_session_scope_and_rejects_a_conflicting_root() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let native = uia_events::NativeSubscription::test_only_lease();
        let hash = native.status()["windowHandleHash"].as_str().unwrap().to_string();
        let mut observed = session();
        observed.id = "native-toggle-wait".to_string();
        observed.native_uia = Some(native);
        store_native_session(&runtime, observed);
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        let args = json!({"sessionId":"native-toggle-wait","eventFallbackMs":100});
        let mut query = JsonObject::new();
        let pacer = runtime.wait_pacer(
            &tool, now_ms(), args.as_object().unwrap(), "uia_toggle_state", &mut query, 50,
        ).unwrap();
        assert_eq!(query["windowHandleHash"], hash);
        assert_eq!(pacer.native.unwrap().window_hash, hash);
        query.insert("windowHandleHash".into(), json!("different-target"));
        let result = runtime.wait_pacer(
            &tool, now_ms(), args.as_object().unwrap(), "uia_toggle_state", &mut query, 50,
        ).err().unwrap();
        assert_eq!(result["error"]["code"], "validation_failed");
        assert_eq!(result["evidence"]["degradedReason"], "wait_session_window_mismatch");
    }

    #[test]
    fn boolean_wait_requires_scope_and_a_control_selector_before_reading() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for condition in ["uia_enabled", "uia_disabled", "uia_onscreen", "uia_offscreen", "uia_selected", "uia_unselected"] {
            for (mut args, path) in [
                (json!({"query":{"name":"Save"}}), "$.windowHandleHash"),
                (json!({"windowHandleHash":"fixture"}), "$.query"),
                (json!({"query":{"windowHandleHash":"fixture", "index":0}}), "$.query"),
                (json!({"sessionId":"missing", "query":{"index":1}}), "$.query"),
            ] {
                args["condition"] = json!(condition);
                let result = runtime.run_tool("observe.waitFor", &args);
                assert_eq!(result["error"]["code"], "validation_failed", "{result:?}");
                assert_eq!(result["evidence"]["inputPath"], path);
                assert_eq!(result["evidence"]["conditionVerified"], false);
                assert_eq!(result["evidence"]["attempts"], 0);
            }
        }
    }

    #[test]
    fn boolean_wait_requires_a_matching_read_and_retains_it_in_summary() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        for (condition, field, observation, expected) in [
            ("uia_enabled", "isEnabled", "enabledObservation", true),
            ("uia_disabled", "isEnabled", "enabledObservation", false),
            ("uia_onscreen", "isOffscreen", "offscreenObservation", false),
            ("uia_offscreen", "isOffscreen", "offscreenObservation", true),
            ("uia_selected", "isSelected", "selectedObservation", true),
            ("uia_unselected", "isSelected", "selectedObservation", false),
        ] {
            let (property, value) = boolean_wait_state(condition).unwrap();
            assert_eq!(value, expected);
            let sample = json!({
                "route":"uia", "target":{"targetId":"uia:state-test", "runtimeIdHash":"state-test", (field):expected},
                (field):expected, (observation):{"readCompleted":true,"rawState":expected},
                "uiaStateIdentityMatched":true, "dispatched":false, "verified":false,
            });
            let payload = uia_wait_observation(sample.as_object().unwrap().clone()).unwrap();
            let (matched, payload) = evaluate_state_observation(property, &json!(!expected), Ok(payload)).unwrap();
            assert!(!matched);
            let (matched, payload) = evaluate_state_observation(property, &json!(expected), Ok(payload)).unwrap();
            assert!(matched);
            let result = runtime.wait_for_matched(&tool, now_ms(), condition, 2, Instant::now(), payload);
            assert_eq!(result["data"]["target"][field], expected);
            let summary = crate::result::apply_evidence_level(result, Some("summary"), None);
            let evidence = &summary["evidence"];
            assert_eq!(evidence["conditionVerified"], true);
            assert_eq!(evidence["verified"], false);
            assert_eq!(evidence["dispatched"], false);
            assert_eq!(evidence[field], expected);
            assert_eq!(evidence[observation], sample[observation]);
        }
    }

    #[test]
    fn toggle_wait_keeps_valid_mismatches_and_complete_missing_element_reads_pending() {
        for expected in ["off", "on", "indeterminate"] {
            for observed in ["off", "on", "indeterminate"] {
                let payload = json!({"toggleState":observed,"observationCompleted":true,"observationStatus":"state_read"})
                    .as_object().unwrap().clone();
                let (matched, retained) = evaluate_state_observation(uia::StateProperty::Toggle, &json!(expected), Ok(payload.clone())).unwrap();
                assert_eq!(matched, expected == observed);
                assert_eq!(retained, payload);
            }
        }
        let missing = json!({"observationCompleted":true,"observationStatus":"not_found","searchComplete":true})
            .as_object().unwrap().clone();
        let error = crate::providers::ProviderError::new("target_not_found", "Missing", missing.clone());
        let (matched, retained) = evaluate_state_observation(uia::StateProperty::Toggle, &json!("on"), Err(error)).unwrap();
        assert!(!matched);
        assert_eq!(retained, missing);
        for (code, payload) in [
            ("target_not_found", json!({"observationCompleted":false,"observationStatus":"not_found"})),
            ("provider_unavailable", json!({"toggleStateObservation":{"readCompleted":false,"hresult":"0x80004005"}})),
            ("target_not_found", json!({"observationCompleted":true,"observationStatus":"unavailable"})),
        ] {
            let error = crate::providers::ProviderError::new(code, "Unavailable", payload.as_object().unwrap().clone());
            let retained = evaluate_state_observation(uia::StateProperty::Toggle, &json!("off"), Err(error)).unwrap_err();
            assert_eq!(retained.code, code);
            assert_eq!(retained.payload, *payload.as_object().unwrap());
        }
    }

    #[test]
    fn toggle_wait_reports_condition_verification_without_dispatch_or_action_verification() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        let sample = json!({
            "route":"uia","target":{"targetId":"uia:toggle-wait","runtimeIdHash":"toggle-wait"},
            "toggleState":"on","expectedToggleState":"on",
            "toggleStateObservation":{"readAttempted":true,"readCompleted":true,"rawState":1,"hresult":null},
            "uiaStateIdentityScope":"top_level_handle_thread_process_snapshots",
            "uiaStateIdentityPhase":"after_read","uiaStateIdentityMatched":true,
            "observationCompleted":true,"observationStatus":"state_read",
            "dispatched":false,"verified":false,"visualChangeObserved":null,
        });
        let payload = uia_wait_observation(sample.as_object().unwrap().clone()).unwrap();
        let (matched, payload) = evaluate_state_observation(uia::StateProperty::Toggle, &json!("on"), Ok(payload)).unwrap();
        assert!(matched);
        let result = runtime.wait_for_matched(&tool, now_ms(), "uia_toggle_state", 1, Instant::now(), payload);
        for level in ["standard", "summary"] {
            let rendered = crate::result::apply_evidence_level(result.clone(), Some(level), None);
            let evidence = &rendered["evidence"];
            assert_eq!(evidence["conditionVerified"], true);
            assert_eq!(evidence["verified"], false);
            assert_eq!(evidence["dispatched"], false);
            assert_eq!(evidence.get("visualChangeObserved"), Some(&Value::Null));
            for key in ["expectedToggleState", "toggleState", "toggleStateObservation",
                "uiaStateIdentityScope", "uiaStateIdentityPhase", "uiaStateIdentityMatched"] {
                assert_eq!(evidence[key], sample[key], "{level}/{key}");
            }
        }
        assert_eq!(result["data"]["lastObservation"]["observationStatus"], "state_read");
        assert_eq!(result["data"]["target"]["kind"], "uia");
    }

    #[test]
    fn native_wait_selector_validates_session_and_condition_without_starting_a_worker() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let before = uia_events::registry_status();
        for arguments in [
            json!({"condition": "uia_present", "sessionId": ""}),
            json!({"condition": "uia_present", "sessionId": "  "}),
            json!({"condition": "uia_present", "sessionId": 1}),
            json!({"condition": "frame_changed", "sessionId": "missing"}),
            json!({"condition": "uia_present", "sessionId": "missing", "intervalMs": 200, "eventFallbackMs": 100}),
        ] {
            let invalid = runtime.run_tool("observe.waitFor", &arguments);
            assert_eq!(invalid["error"]["code"], json!("validation_failed"), "{invalid:?}");
        }
        let missing = runtime.run_tool("observe.waitFor", &json!({
            "condition": "uia_absent", "sessionId": "missing",
        }));
        assert_eq!(missing["error"]["code"], json!("target_not_found"));
        let start = runtime.run_tool("observe.start", &json!({"includeWindowSummary": false}));
        let session_id = start["data"]["sessionId"].as_str().unwrap();
        let unavailable = runtime.run_tool("observe.waitFor", &json!({
            "condition": "uia_present", "sessionId": session_id,
        }));
        assert_eq!(unavailable["error"]["code"], json!("provider_unavailable"));
        for (result, reason) in [
            (missing, "observation_session_unavailable"),
            (unavailable, "native_uia_subscription_unavailable"),
        ] {
            let summary = crate::result::apply_evidence_level(result, Some("summary"), None);
            let evidence = &summary["evidence"];
            assert_eq!(evidence["degradedReason"], reason);
            assert_eq!(evidence["nativeEventsRequired"], true);
            assert_eq!(evidence["route"], "none");
            assert_eq!(evidence["attempts"], 0);
            assert_eq!(evidence.get("visualChangeObserved"), Some(&Value::Null));
            for key in ["fallbackAttempted", "dispatched", "captureAttempted", "minimizedWakeAttempted",
                "minimizedWakeApplied", "observationCompleted", "matched", "conditionVerified", "verified"] {
                assert_eq!(evidence[key], false, "{reason}/{key}");
            }
        }
        assert_eq!(uia_events::registry_status()["workerState"], before["workerState"]);
    }

    #[cfg(windows)]
    #[test]
    fn native_wait_honors_integral_json_number_fallback() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let native = uia_events::NativeSubscription::test_only_lease();
        let mut observed = session();
        observed.id = "native-wait-numbers".to_string();
        observed.native_uia = Some(native);
        store_native_session(&runtime, observed);
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        let args: Value = serde_json::from_str(
            r#"{"sessionId":"native-wait-numbers","eventFallbackMs":100.0}"#,
        ).unwrap();
        let mut query = JsonObject::new();
        let pacer = runtime.wait_pacer(
            &tool, now_ms(), args.as_object().unwrap(), "uia_present", &mut query, 50,
        ).unwrap();
        assert_eq!(pacer.native.unwrap().fallback_ms, 100);
    }

    #[test]
    fn wait_validates_event_fallback_even_in_polling_mode() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        let pace = |args: Value| {
            runtime.wait_pacer(
                &tool,
                now_ms(),
                args.as_object().unwrap(),
                "uia_present",
                &mut JsonObject::new(),
                200,
            )
        };

        for value in [Value::Null, json!(49), json!(100.5), json!(10001)] {
            let Err(failure) = pace(json!({"eventFallbackMs": value})) else {
                panic!("unexpected polling for eventFallbackMs={value}");
            };
            assert_eq!(failure["error"]["code"], "validation_failed");
            let evidence = &failure["evidence"];
            assert_eq!(evidence["inputPath"], "$.eventFallbackMs");
            assert_eq!(evidence["attempts"], 0);
            assert_eq!(evidence["captureAttempted"], false);
            assert_eq!(evidence["dispatched"], false);
        }
        for args in [
            json!({}),
            json!({"eventFallbackMs": 50}),
            json!({"eventFallbackMs": 100.0}),
            json!({"eventFallbackMs": 10000}),
        ] {
            let pacer = pace(args).unwrap();
            assert!(pacer.native.is_none());
            assert_eq!(pacer.interval_ms, 200);
        }
        let native = pace(json!({"sessionId": "missing", "eventFallbackMs": 100}));
        let failure = native.err().unwrap();
        assert_eq!(
            failure["evidence"]["degradedReason"],
            "wait_event_fallback_below_interval"
        );
    }

    #[test]
    fn wait_integer_arguments_preserve_values_and_reject_invalid_settings() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        for (name, default, minimum, maximum) in [
            ("timeoutMs", 3000, 50, 30000),
            ("intervalMs", 200, 50, 2000),
            ("eventFallbackMs", 2000, 50, 10000),
            ("channelThreshold", 16, 1, 255),
        ] {
            assert_eq!(
                runtime.wait_integer_argument(&tool, now_ms(), &JsonObject::new(), name, default, minimum..=maximum).unwrap(),
                default,
            );
            for value in [json!(minimum), json!(maximum), json!(minimum as f64), json!(maximum as f64)] {
                let mut args = JsonObject::new();
                args.insert(name.to_string(), value.clone());
                let parsed = runtime.wait_integer_argument(&tool, now_ms(), &args, name, default, minimum..=maximum).unwrap();
                assert_eq!(parsed as f64, value.as_f64().unwrap(), "{name}: {value}");
            }
            for value in [
                Value::Null, json!(true), json!("100"),
                json!(minimum - 1), json!(maximum + 1), json!(minimum as f64 + 0.5),
            ] {
                let mut args = JsonObject::new();
                args.insert(name.to_string(), value.clone());
                let failure = runtime.wait_integer_argument(&tool, now_ms(), &args, name, default, minimum..=maximum).unwrap_err();
                assert_eq!(failure["error"]["code"], json!("validation_failed"), "{name}: {value}");
                assert_eq!(failure["evidence"]["inputPath"], json!(format!("$.{name}")));
                assert_eq!(failure["evidence"]["captureAttempted"], json!(false));
                assert_eq!(failure["evidence"]["captureProduced"], json!(false));
                assert_eq!(failure["evidence"]["dispatched"], json!(false));
                assert_eq!(failure["evidence"]["dispatchPrimitiveAttempts"], json!(0));
                assert_eq!(failure["evidence"]["conditionVerified"], json!(false));
                assert_eq!(failure["evidence"]["verified"], json!(false));
            }
        }
    }

    #[test]
    fn wait_min_change_ratio_preserves_valid_values_and_omission_default() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        assert_eq!(runtime.wait_min_change_ratio(&tool, now_ms(), &JsonObject::new()).unwrap(), 0.01);
        for value in [json!(0.0001), json!(0.01), json!(0.5), json!(1), json!(1.0)] {
            let args = json!({"minChangeRatio": value});
            assert_eq!(
                runtime.wait_min_change_ratio(&tool, now_ms(), args.as_object().unwrap()).unwrap(),
                value.as_f64().unwrap(),
            );
        }
    }

    #[test]
    fn wait_rejects_invalid_change_ratios_before_capture_or_session_admission() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let before = uia_events::registry_status();
        for condition in ["frame_changed", "text_absent", "image_absent", "uia_present"] {
            for value in [
                Value::Null, json!(true), json!("0.01"), json!([]), json!({}),
                json!(-1.0), json!(0.0), json!(0.00001), json!(1.0001), json!(2),
            ] {
                let mut args = json!({
                    "condition": condition, "minChangeRatio": value,
                    "timeoutMs": 50, "intervalMs": 50,
                    "query": {
                        "windowHandleHash": "must-not-be-read", "minimizedStrategy": "background_wake",
                        "text": "expected", "templateBase64": "invalid",
                    },
                });
                if condition == "uia_present" {
                    args["sessionId"] = json!("must-not-be-admitted");
                }
                let result = runtime.run_tool("observe.waitFor", &args);
                assert_eq!(result["error"]["code"], json!("validation_failed"), "{condition}: {value}: {result:?}");
                let evidence = &result["evidence"];
                assert_eq!(evidence["inputPath"], json!("$.minChangeRatio"), "{condition}: {value}: {result:?}");
                assert_eq!(evidence["route"], json!("none"));
                assert_eq!(evidence["degradedReason"], json!("wait_min_change_ratio_invalid"));
                assert_eq!(evidence["observationStatus"], json!("unavailable"));
                assert_eq!(evidence["dispatchPrimitiveAttempts"], json!(0));
                for key in [
                    "captureAttempted", "captureProduced", "captureFrameReadbackCompleted",
                    "captureOutputDelivered", "printWindowFallbackAttempted",
                    "minimizedWakeAttempted", "minimizedWakeApplied", "dispatched",
                    "observationCompleted", "matched", "conditionVerified", "verified",
                    "intrusiveFallbackRequired",
                ] {
                    assert_eq!(evidence[key], json!(false), "{condition}: {value}: {key}");
                }
                assert_eq!(evidence["visualChangeObserved"], Value::Null);
                assert!(evidence.get("visualChangeObserved").is_some());
                assert!(evidence.get("lastObservation").is_none());
                assert!(!result.contains_key("data"));
            }
        }
        assert_eq!(uia_events::registry_status()["workerState"], before["workerState"]);
        assert!(runtime.state.read().unwrap().targets.is_empty());
    }

    #[test]
    fn wait_rejects_fractional_settings_before_session_admission() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let before = uia_events::registry_status();
        for (name, value) in [
            ("timeoutMs", 100.5),
            ("intervalMs", 100.5),
            ("eventFallbackMs", 100.5),
            ("channelThreshold", 1.5),
        ] {
            let mut args = json!({"condition":"uia_present","sessionId":"must-not-be-read"})
                .as_object().cloned().unwrap();
            args.insert(name.to_string(), json!(value));
            let failure = runtime.run_tool("observe.waitFor", &Value::Object(args));
            assert_eq!(failure["error"]["code"], json!("validation_failed"), "{failure:?}");
            assert_eq!(failure["evidence"]["inputPath"], json!(format!("$.{name}")));
            assert_eq!(failure["evidence"]["captureAttempted"], json!(false));
            assert_eq!(failure["evidence"]["dispatchPrimitiveAttempts"], json!(0));
            assert_eq!(failure["evidence"]["conditionVerified"], json!(false));
        }
        assert_eq!(uia_events::registry_status()["workerState"], before["workerState"]);
    }

    #[cfg(windows)]
    #[test]
    fn native_wait_reuses_only_the_session_target_and_cancellation_precedes_a_condition_read() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let native = uia_events::NativeSubscription::test_only_lease();
        let mut observed = session();
        observed.id = "native-wait".to_string();
        observed.native_uia = Some(native.clone());
        store_native_session(&runtime, observed);
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        let args = json!({"sessionId": "native-wait"});
        let mut query = JsonObject::new();
        let pacer = runtime.wait_pacer(&tool, now_ms(), args.as_object().unwrap(), "uia_present", &mut query, 50).unwrap();
        assert_eq!(query["windowHandleHash"], json!("controlled-window"));
        assert!(pacer.native.is_some());
        let mut uppercase_query = json!({"windowHandleHash": " CONTROLLED-WINDOW "})
            .as_object().cloned().unwrap();
        let _ = runtime.wait_pacer(&tool, now_ms(), args.as_object().unwrap(), "uia_present", &mut uppercase_query, 50).unwrap();
        assert_eq!(uppercase_query["windowHandleHash"], json!("controlled-window"));
        for (mut args, path) in [
            (json!({"windowHandleHash": "another-window"}), "$.windowHandleHash"),
            (json!({"query": {"windowHandleHash": "another-window"}}), "$.query.windowHandleHash"),
        ] {
            args["sessionId"] = json!("native-wait");
            args["condition"] = json!("uia_present");
            let mismatched = runtime.run_tool("observe.waitFor", &args);
            assert_eq!(mismatched["error"]["code"], "validation_failed");
            assert_eq!(mismatched["evidence"]["degradedReason"], "wait_session_window_mismatch");
            assert_eq!(mismatched["evidence"]["inputPath"], path);
            assert_eq!(mismatched["evidence"]["attempts"], 0);
        }
        let invalid_hash_type = runtime.run_tool("observe.waitFor", &json!({
            "sessionId": "native-wait", "condition": "uia_present",
            "query": {"windowHandleHash": 1},
        }));
        assert_eq!(invalid_hash_type["error"]["code"], json!("validation_failed"));
        native.cancel();
        let cancelled = runtime.run_tool("observe.waitFor", &json!({
            "sessionId": "native-wait", "condition": "uia_present", "query": {"name": "unread"},
        }));
        assert_eq!(cancelled["error"]["code"], json!("observation_cancelled"), "{cancelled:?}");
        assert_eq!(cancelled["evidence"]["attempts"], json!(0));
        assert_eq!(cancelled["evidence"]["route"], "uia-native-events");
        assert_eq!(cancelled["evidence"]["observationStatus"], "unavailable");
        assert_eq!(cancelled["evidence"]["captureRoute"], "none");
        assert_eq!(cancelled["evidence"].get("visualChangeObserved"), Some(&Value::Null));
        for key in ["captureAttempted", "minimizedWakeApplied", "dispatched", "observationCompleted"] {
            assert_eq!(cancelled["evidence"][key], false, "{key}");
        }
        assert_eq!(cancelled["evidence"]["conditionVerified"], json!(false));
        assert_eq!(cancelled["evidence"]["verified"], json!(false));
        assert_eq!(cancelled["evidence"]["nativeEventWakeups"], json!(0));
        assert_eq!(cancelled["evidence"]["nativeEventsConsumed"], json!(false));
        assert_eq!(cancelled["evidence"]["nativeUiaEvents"]["callbacksCancelled"], json!(true));
        assert_eq!(cancelled["evidence"]["minimizedWakeAttempted"], json!(false));
        assert!(runtime.live_session("native-wait").is_some(), "waiting must not delete its owner session");
    }

    #[cfg(windows)]
    #[test]
    fn native_cancellation_after_read_keeps_last_sample_without_verifying_absence() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        let subscription = uia_events::NativeSubscription::test_only_lease();
        let mut pacer = WaitPacer::polling(50);
        pacer.native = Some(NativeWait {
            session_id: "cancel-after-read".to_string(), subscription: subscription.clone(),
            window_hash: "controlled-window".to_string(), before: window::SessionSnapshot::capture(),
            minimized_before: None, cursor: 0, fallback_ms: 2000,
        });
        pacer.begin_observation().unwrap();
        let last = json!({"route":"uia", "observationCompleted":true, "observationStatus":"not_found",
            "foregroundPreserved":true, "cursorPreserved":false, "backgroundSafe":false});
        let sample = last.as_object().unwrap().clone();
        pacer.record_uia_sample(&Ok(sample.clone()));
        subscription.cancel();
        let mut result = runtime.wait_for_provider_failure(
            &tool, now_ms(), pacer.ensure_active().unwrap_err(), 1, Instant::now(), Some(sample),
        );
        pacer.attach(&mut result);
        let evidence = &result["evidence"];
        assert_eq!(result["error"]["code"], "observation_cancelled");
        assert_eq!(evidence["attempts"], 1);
        assert_eq!(evidence["route"], "uia-native-events");
        assert_eq!(evidence["lastObservation"], last);
        assert_eq!(evidence["observationStatus"], "unavailable");
        assert_eq!(evidence.get("visualChangeObserved"), Some(&Value::Null));
        for key in ["captureAttempted", "minimizedWakeApplied", "dispatched", "observationCompleted",
            "conditionVerified", "verified", "backgroundSafe", "nativeEventsConsumed"] {
            assert_eq!(evidence[key], false, "{key}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn native_wait_metadata_preserves_the_original_failure_status() {
        let mut pacer = WaitPacer::polling(50);
        pacer.native = Some(NativeWait {
            session_id: "native-wait".to_string(),
            subscription: uia_events::NativeSubscription::test_only_lease(),
            window_hash: "controlled-window".to_string(),
            before: window::SessionSnapshot::capture(),
            minimized_before: None, cursor: 0, fallback_ms: 2000,
        });
        let original = json!({"pendingHandlerCount": 1, "registrationState": "cleanup_failed"});
        let mut result = json!({"evidence": {
            "nativeUiaEvents": original, "verified": false, "backgroundSafe": false,
        }})
            .as_object().cloned().unwrap();
        pacer.attach(&mut result);
        assert_eq!(result["evidence"]["nativeUiaEvents"], original);
        assert_eq!(result["evidence"]["nativeUiaEventsAfterWait"]["pendingHandlerCount"], json!(0));
        assert_eq!(result["evidence"]["waitRoute"], json!("uia-native-events-with-periodic-recheck"));
        assert_eq!(result["evidence"]["verified"], json!(false));
        assert_eq!(result["evidence"]["backgroundSafe"], json!(false));
    }

    #[test]
    fn outer_wait_endpoints_preserve_both_provider_and_native_wait_intervals() {
        let provider = json!({"foregroundPreserved": false, "cursorPreserved": true});
        let mut payload = json!({
            "foregroundPreserved": true, "cursorPreserved": true,
            "foregroundChanged": false, "pointerMoved": false,
            "providerObservation": provider, "verified": false,
        }).as_object().cloned().unwrap();
        let outer = window::SessionObservation {
            foreground_preserved: Some(false), cursor_preserved: None,
        };
        attach_wait_observation(&mut payload, outer);
        assert_eq!(payload["providerObservation"], provider);
        assert_eq!(payload["waitObservation"]["foregroundPreserved"], json!(true));
        assert_eq!(payload["waitObservation"]["foregroundChanged"], false);
        assert_eq!(payload["waitObservation"]["pointerMoved"], false);
        assert_eq!(payload["foregroundPreserved"], json!(false));
        assert_eq!(payload["foregroundChanged"], true);
        assert_eq!(payload.get("cursorPreserved"), Some(&Value::Null));
        assert_eq!(payload.get("pointerMoved"), Some(&Value::Null));
        assert_eq!(payload["backgroundSafe"], json!(false));
        assert_eq!(payload["verified"], json!(false));
    }

    #[test]
    fn stable_wait_endpoints_keep_inner_cursor_movement_and_failure() {
        let mut payload = json!({
            "cursorPreserved": false, "pointerMoved": true, "backgroundSafe": false,
            "degradedReason": "subscription_cancelled", "verified": false, "dispatched": false
        }).as_object().unwrap().clone();
        attach_wait_observation(&mut payload, window::SessionObservation {
            foreground_preserved: Some(true), cursor_preserved: Some(true),
        });
        assert_eq!(payload["cursorPreserved"], true);
        assert_eq!(payload["pointerMoved"], false);
        assert!(!payload.contains_key("foregroundChanged"));
        assert_eq!(payload["providerObservation"]["pointerMoved"], true);
        assert_eq!(payload["backgroundSafe"], false);
        assert_eq!(payload["degradedReason"], "subscription_cancelled");
        assert_eq!(payload["verified"], false);
        assert_eq!(payload["dispatched"], false);
    }

    #[test]
    fn observation_start_request_key_replays_the_original_session_result() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let args = json!({"requestKey":" lost-reply ", "includeWindowSummary":false, "ttlMs":60000});
        let first = runtime.run_tool("observe.start", &args);
        assert_eq!(first["ok"], true, "{first:?}");
        let replay = runtime.run_tool("observe.start", &json!({
            "requestKey":"lost-reply", "includeWindowSummary":false, "ttlMs":60000,
        }));
        assert_eq!(replay["ok"], true, "{replay:?}");
        assert_eq!(replay["data"]["sessionId"], first["data"]["sessionId"]);
        assert_eq!(replay["data"]["expiresAt"], first["data"]["expiresAt"]);
        assert_eq!(replay["evidence"]["idempotentReplay"], true);
        assert_eq!(runtime.state.read().unwrap().sessions.len(), 1);
        assert_eq!(runtime.state.read().unwrap().observation_start_requests.len(), 1);
    }

    #[test]
    fn observation_start_rejects_raw_request_key_over_schema_length_before_reserving() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let request_key = format!(" {} ", "x".repeat(128));
        let result = runtime.run_tool("observe.start", &json!({
            "requestKey": request_key, "includeWindowSummary": false,
        }));
        assert_eq!(result["ok"], false);
        assert_eq!(result["error"]["code"], "validation_failed");
        assert_eq!(result["evidence"]["inputPath"], "$.requestKey");
        assert!(runtime.state.read().unwrap().sessions.is_empty());
        assert!(runtime.state.read().unwrap().observation_start_requests.is_empty());
    }

    #[test]
    fn observation_start_request_key_is_released_after_its_session_is_stopped() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let args = json!({
            "requestKey": "reuse-after-stop",
            "includeWindowSummary": false,
            "ttlMs": 60000,
        });
        let first = runtime.run_tool("observe.start", &args);
        assert_eq!(first["ok"], true, "{first:?}");
        let stopped = runtime.run_tool(
            "observe.stop",
            &json!({"sessionId": first["data"]["sessionId"]}),
        );
        assert_eq!(stopped["ok"], true, "{stopped:?}");
        assert_eq!(stopped["data"]["stopped"], true);

        let next = runtime.run_tool("observe.start", &args);
        assert_eq!(next["ok"], true, "{next:?}");
        assert_ne!(next["data"]["sessionId"], first["data"]["sessionId"]);
        assert_eq!(runtime.state.read().unwrap().sessions.len(), 1);
        assert_eq!(runtime.state.read().unwrap().observation_start_requests.len(), 1);
    }

    #[test]
    fn observation_start_request_key_conflict_is_rejected_before_creating_another_session() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let first = runtime.run_tool("observe.start", &json!({
            "requestKey":"single-use", "includeWindowSummary":false, "ttlMs":60000,
        }));
        assert_eq!(first["ok"], true, "{first:?}");
        let conflict = runtime.run_tool("observe.start", &json!({
            "requestKey":"single-use", "includeWindowSummary":false, "ttlMs":61000,
        }));
        assert_eq!(conflict["ok"], false);
        assert_eq!(conflict["error"]["code"], "validation_failed");
        assert_eq!(conflict["evidence"]["idempotencyKeyConflict"], true);
        assert_eq!(conflict["evidence"]["dispatched"], false);
        assert_eq!(runtime.state.read().unwrap().sessions.len(), 1);
        assert_eq!(runtime.state.read().unwrap().observation_start_requests.len(), 1);
    }

    #[test]
    fn observation_start_without_request_key_keeps_creating_distinct_sessions() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let first = runtime.run_tool("observe.start", &json!({"includeWindowSummary":false}));
        let second = runtime.run_tool("observe.start", &json!({"includeWindowSummary":false}));
        assert_eq!(first["ok"], true, "{first:?}");
        assert_eq!(second["ok"], true, "{second:?}");
        assert_ne!(first["data"]["sessionId"], second["data"]["sessionId"]);
        assert_eq!(runtime.state.read().unwrap().sessions.len(), 2);
        assert!(runtime.state.read().unwrap().observation_start_requests.is_empty());
    }

    #[test]
    fn observation_start_concurrent_same_key_creates_at_most_one_session() {
        let runtime = std::sync::Arc::new(Runtime::new(crate::types::RuntimeEnv::new()));
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let threads: Vec<_> = (0..8).map(|_| {
            let runtime = runtime.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                runtime.run_tool("observe.start", &json!({
                    "requestKey":"parallel-start", "includeWindowSummary":false, "ttlMs":60000,
                }))
            })
        }).collect();
        let results: Vec<_> = threads.into_iter().map(|thread| thread.join().unwrap()).collect();
        let successful: Vec<_> = results.iter().filter(|result| result["ok"] == true).collect();
        assert!(!successful.is_empty(), "{results:?}");
        let session_id = successful[0]["data"]["sessionId"].clone();
        assert!(successful.iter().all(|result| result["data"]["sessionId"] == session_id));
        assert!(results.iter().all(|result| result["ok"] == true
            || result["error"]["code"] == "idempotency_in_progress"));
        assert_eq!(runtime.state.read().unwrap().sessions.len(), 1);
        assert_eq!(runtime.state.read().unwrap().observation_start_requests.len(), 1);
    }

    #[test]
    fn observation_start_unconfirmed_result_keeps_its_key_bound_until_expiry() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let expires_at = now_ms().saturating_add(60_000);
        let reservation = runtime.reserve_observation_start(
            "unconfirmed".to_string(), json!({"includeUiaEvents":true}).as_object().unwrap().clone(),
            "obs_unconfirmed".to_string(), expires_at,
        );
        let super::super::ObservationStartAdmission::Reserved(mut reservation) = reservation else {
            panic!("expected request reservation");
        };
        let error = failure(
            &crate::catalog::tool_by_name("observe.start").unwrap(), now_ms(),
            "timeout", "registration reply unavailable", "inspect cleanup", JsonObject::new(), true,
        );
        reservation.finish(error.clone(), true);
        match runtime.reserve_observation_start(
            "unconfirmed".to_string(), json!({"includeUiaEvents":true}).as_object().unwrap().clone(),
            "obs_retry".to_string(), expires_at,
        ) {
            super::super::ObservationStartAdmission::Replay(replay) => assert_eq!(replay["error"]["code"], "timeout"),
            _ => panic!("unconfirmed registration must not be replayed as a new subscription"),
        }
        {
            let mut state = runtime.state.write().unwrap();
            state.prune_observation_start_requests(expires_at);
            assert!(state.observation_start_requests.is_empty());
        }
        assert!(matches!(
            runtime.reserve_observation_start(
                "unconfirmed".to_string(), json!({"includeUiaEvents":true}).as_object().unwrap().clone(),
                "obs_after_expiry".to_string(), expires_at + 1,
            ),
            super::super::ObservationStartAdmission::Reserved(_),
        ));
    }

    #[test]
    fn observation_start_cleanup_without_retry_lease_keeps_its_key_bound_until_expiry() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let expires_at = now_ms().saturating_add(60_000);
        let reservation = runtime.reserve_observation_start(
            "untracked-cleanup".to_string(), json!({"includeUiaEvents":true}).as_object().unwrap().clone(),
            "obs_untracked_cleanup".to_string(), expires_at,
        );
        let super::super::ObservationStartAdmission::Reserved(mut reservation) = reservation else {
            panic!("expected request reservation");
        };
        let mut result = JsonObject::new();
        result.insert("evidence".to_string(), json!({
            "nativeCleanupPending": true,
            "nativeCleanupRetryAvailable": false,
        }));
        assert!(super::observation_start_requires_key_retention(&result));
        reservation.finish(
            result.clone(),
            super::observation_start_requires_key_retention(&result),
        );
        assert!(matches!(
            runtime.reserve_observation_start(
                "untracked-cleanup".to_string(), json!({"includeUiaEvents":true}).as_object().unwrap().clone(),
                "obs_retry".to_string(), expires_at,
            ),
            super::super::ObservationStartAdmission::Replay(_)
        ));
        {
            let mut state = runtime.state.write().unwrap();
            state.prune_observation_start_requests(expires_at);
            assert!(state.observation_start_requests.is_empty());
        }
        assert!(matches!(
            runtime.reserve_observation_start(
                "untracked-cleanup".to_string(), json!({"includeUiaEvents":true}).as_object().unwrap().clone(),
                "obs_after_expiry".to_string(), expires_at + 1,
            ),
            super::super::ObservationStartAdmission::Reserved(_)
        ));
    }

    #[test]
    fn observation_start_request_key_storage_is_bounded_and_releases_in_flight_entries() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let expires_at = now_ms().saturating_add(60_000);
        let mut reservations = Vec::new();
        for index in 0..super::super::MAX_OBSERVATION_START_REQUEST_KEYS {
            let admission = runtime.reserve_observation_start(
                format!("capacity-{index}"),
                JsonObject::new(),
                format!("obs_capacity_{index}"),
                expires_at,
            );
            let super::super::ObservationStartAdmission::Reserved(reservation) = admission else {
                panic!("request-key capacity should admit its configured maximum");
            };
            reservations.push(reservation);
        }
        assert!(matches!(
            runtime.reserve_observation_start(
                "capacity-overflow".to_string(),
                JsonObject::new(),
                "obs_capacity_overflow".to_string(),
                expires_at,
            ),
            super::super::ObservationStartAdmission::Capacity
        ));
        assert_eq!(
            runtime.state.read().unwrap().observation_start_requests.len(),
            super::super::MAX_OBSERVATION_START_REQUEST_KEYS,
        );

        drop(reservations);
        assert!(runtime.state.read().unwrap().observation_start_requests.is_empty());
    }

    #[test]
    fn observation_start_ttl_preserves_integral_values_and_omission_default() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for value in [
            json!(1000), json!(1000.0), json!(37500), json!(37500.0),
            json!(1800000), json!(1800000.0),
        ] {
            let expected = value.as_f64().unwrap() as i64;
            let started = runtime.run_tool("observe.start", &json!({
                "ttlMs": value, "includeWindowSummary": false, "includeUiaEvents": false,
            }));
            assert_eq!(started["ok"], json!(true), "{started:?}");
            assert_eq!(started["data"]["ttlMs"], json!(expected), "{value}");
            let session_id = started["data"]["sessionId"].as_str().unwrap();
            let stored = runtime.live_session(session_id).unwrap();
            assert_eq!(stored.expires_at - stored.created_at, expected);
            assert_eq!(started["data"]["expiresAt"], json!(stored.expires_at));
            assert!(stored.native_uia.is_none());
            assert_eq!(stored.screenshots_started, 0);
            let stopped = runtime.run_tool("observe.stop", &json!({"sessionId": session_id}));
            assert_eq!(stopped["data"]["stopped"], json!(true));
            assert!(runtime.state.read().unwrap().sessions.is_empty());
        }
        let started = runtime.run_tool("observe.start", &json!({"includeWindowSummary": false}));
        assert_eq!(started["data"]["ttlMs"], json!(300000));
        let session_id = started["data"]["sessionId"].as_str().unwrap();
        let stored = runtime.live_session(session_id).unwrap();
        assert_eq!(stored.expires_at - stored.created_at, 300000);
        assert_eq!(
            runtime.run_tool("observe.stop", &json!({"sessionId": session_id}))["data"]["stopped"],
            json!(true),
        );
    }

    #[test]
    fn observation_start_ttl_rejects_invalid_values_before_creating_resources() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let native_before = uia_events::registry_status();
        for value in [
            Value::Null, json!(true), json!("1000"), json!(1000.5), json!(-1),
            json!(999), json!(999.0), json!(1800001), json!(1800001.0),
            json!(u64::MAX),
        ] {
            for include_uia_events in [false, true] {
                let failed = runtime.run_tool("observe.start", &json!({
                    "ttlMs": value, "includeWindowSummary": false,
                    "includeUiaEvents": include_uia_events,
                }));
                assert_eq!(failed["ok"], json!(false), "{value}: {failed:?}");
                assert_eq!(failed["error"]["code"], json!("validation_failed"), "{value}: {failed:?}");
                assert_eq!(failed["evidence"]["inputPath"], json!("$.ttlMs"));
                for key in [
                    "sessionStored", "windowEnumerationAttempted", "nativeUiaSubscriptionAttempted",
                    "captureAttempted", "captureProduced", "dispatched", "verified",
                ] {
                    assert_eq!(failed["evidence"][key], json!(false), "{value}/{key}");
                }
                assert!(runtime.state.read().unwrap().sessions.is_empty());
            }
        }
        let rejected = runtime.run_tool("observe.start", &json!({
            "ttlMs": 1000.5, "includeWindowSummary": true, "includeUiaEvents": true,
        }));
        assert_eq!(rejected["evidence"]["inputPath"], json!("$.ttlMs"));
        assert_eq!(rejected["evidence"]["windowEnumerationAttempted"], json!(false));
        assert_eq!(rejected["evidence"]["nativeUiaSubscriptionAttempted"], json!(false));
        assert!(runtime.state.read().unwrap().sessions.is_empty());
        assert_eq!(uia_events::registry_status()["workerState"], native_before["workerState"]);
    }

    #[test]
    fn observation_start_rejects_blank_targets_before_using_hints_or_creating_resources() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for (direct, hint, path) in [
            (" \t", "hint-target", "$.windowHandleHash"),
            ("direct-target", "", "$.hints.windowHandleHash"),
        ] {
            for native in [false, true] {
                let result = runtime.run_tool("observe.start", &json!({
                    "windowHandleHash": direct, "hints": {"windowHandleHash": hint},
                    "includeUiaEvents": native,
                }));
                assert_eq!(result["error"]["code"], "validation_failed");
                let evidence = &result["evidence"];
                assert_eq!(evidence["inputPath"], path);
                for key in ["sessionStored", "windowEnumerationAttempted", "nativeUiaSubscriptionAttempted"] {
                    assert_eq!(evidence[key], false, "{key}");
                }
            }
        }
        assert!(runtime.state.read().unwrap().sessions.is_empty());
    }

    #[test]
    fn requested_frame_blank_target_does_not_use_session_hint_or_change_baseline() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let start = runtime.run_tool("observe.start", &json!({
            "includeWindowSummary": false, "windowHandleHash": " direct-target ",
            "hints": {"windowHandleHash": "hint-target"},
        }));
        let id = start["data"]["sessionId"].as_str().unwrap();
        let before = runtime.update_session(id, |s| {
            s.last_frame_hash = Some("baseline".to_string());
            s.last_frame_route = Some("wgc");
            s.last_frame_window_hash = Some("direct-target".to_string());
        }).unwrap();
        assert_eq!(before.hints["windowHandleHash"], "direct-target");
        for hash in [json!(""), json!(" \t"), Value::Null] {
            let result = runtime.run_tool("observe.snapshot", &json!({
                "sessionId": id, "windowHandleHash": hash, "includeFrameDiff": true, "refresh": true,
            }));
            assert_eq!(result["error"]["code"], "validation_failed");
            let evidence = &result["evidence"];
            assert_eq!(evidence["inputPath"], "$.windowHandleHash");
            for key in ["windowRefreshApplied", "nativeEventBufferDrained", "captureAttempted", "dispatched", "verified"] {
                assert_eq!(evidence[key], false, "{key}");
            }
        }
        let after = runtime.live_session(id).unwrap();
        assert_eq!(after.screenshots_started, 0);
        assert_eq!(after.cursor, before.cursor);
        assert_eq!(after.last_frame_hash, before.last_frame_hash);
        assert_eq!(after.last_frame_route, before.last_frame_route);
        assert_eq!(after.last_frame_window_hash, before.last_frame_window_hash);
    }

    #[test]
    fn lightweight_observation_and_invalid_native_selector_do_not_start_an_event_worker() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let before = uia_events::registry_status();
        let start = runtime.run_tool("observe.start", &json!({
            "includeWindowSummary": false, "windowHandleHash": "not-a-native-target",
        }));
        assert_eq!(start["ok"], json!(true));
        assert_eq!(start["data"]["providerState"], json!("lightweight"));
        assert_observation_only(&start);
        assert!(!start["data"].as_object().unwrap().contains_key("nativeUiaEvents"));
        let session_id = start["data"]["sessionId"].as_str().unwrap();
        assert!(runtime.live_session(session_id).unwrap().native_uia.is_none());
        let stopped = runtime.run_tool("observe.stop", &json!({"sessionId": session_id}));
        assert_eq!(stopped["data"]["stopped"], json!(true));
        assert_observation_only(&stopped);
        for selector in [json!({}), json!({"windowHandleHash": "  "}), json!({"hints": {"windowHandleHash": ""}})] {
            let mut args = selector.as_object().unwrap().clone();
            args.insert("includeUiaEvents".to_string(), json!(true));
            args.insert("includeWindowSummary".to_string(), json!(false));
            let failed = runtime.run_tool("observe.start", &json!(args));
            assert_eq!(failed["error"]["code"], json!("validation_failed"));
        }
        assert_eq!(uia_events::registry_status()["workerState"], before["workerState"]);
    }

    #[test]
    fn expired_start_does_not_displace_any_live_session() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for index in 0..super::super::MAX_SESSIONS {
            let mut live = session();
            live.id = format!("live-{index}");
            runtime.store_session(live).unwrap();
        }
        let mut expired = session();
        expired.expires_at = now_ms();
        let rejected = runtime.store_session(expired).unwrap_err();
        let failed = runtime.observation_store_failure(
            &crate::catalog::tool_by_name("observe.start").unwrap(), now_ms(), rejected,
            window::SessionSnapshot::capture(), None, None,
        );
        assert_eq!(failed["error"]["code"], "timeout");
        assert_eq!(failed["evidence"]["degradedReason"], "observation_expired_before_storage");
        assert_eq!(failed["evidence"]["sessionStored"], false);
        assert_eq!(failed["evidence"]["route"], "none");
        let state = runtime.state.read().unwrap();
        assert_eq!(state.sessions.len(), super::super::MAX_SESSIONS);
        assert!(!state.sessions.contains_key("test"));
    }

    #[cfg(windows)]
    #[test]
    fn expired_native_start_reports_unacknowledged_cleanup_after_store_rejection() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let mut expired = session();
        expired.expires_at = 0;
        expired.native_uia = Some(uia_events::NativeSubscription::test_only_lease());
        let mut reservation = runtime.reserve_observation_cleanup().unwrap().unwrap();
        let rejected = runtime.store_session_with_reservation(expired, Some(&mut reservation)).unwrap_err();
        let failed = runtime.observation_store_failure(
            &crate::catalog::tool_by_name("observe.start").unwrap(), now_ms(), rejected,
            window::SessionSnapshot::capture(), None, Some(&mut reservation),
        );
        let summary = crate::result::apply_evidence_level(failed, Some("summary"), None);
        assert_eq!(summary["error"]["code"], "timeout");
        let evidence = &summary["evidence"];
        assert_eq!(evidence["route"], "uia-native-events");
        assert_eq!(evidence["nativeUiaEvents"]["callbacksCancelled"], true);
        assert_eq!(evidence["nativeUiaCleanupError"]["code"], "provider_unavailable");
        for key in ["sessionStored", "nativeHandlerRemovalAcknowledged", "dispatched", "verified"] {
            assert_eq!(evidence[key], false);
        }
        assert_eq!(evidence["nativeCleanupRetryAvailable"], true);
        assert!(runtime.state.read().unwrap().sessions.is_empty());
        let retry = runtime.run_tool("observe.stop", &json!({"sessionId": "test"}));
        assert_eq!(retry["ok"], false);
        assert_eq!(retry["evidence"]["nativeHandlerRemovalAcknowledged"], false);
        assert_eq!(retry["evidence"]["sessionExpired"], true);
        assert!(runtime.state.read().unwrap().pending_native_cleanup.contains_key("test"));
    }

    fn store_then_expire(runtime: &Runtime, observed: ObservationSession) {
        if observed.native_uia.is_some() {
            store_native_session(runtime, observed);
        } else {
            runtime.store_session(observed).unwrap();
        }
        runtime.state.write().unwrap().sessions.get_mut("test").unwrap().expires_at = 0;
    }

    #[test]
    fn observation_stop_accounts_for_expired_buffers_only_once() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        store_then_expire(&runtime, session());
        for first in [true, false] {
            let result = runtime.run_tool("observe.stop", &json!({"sessionId": "test"}));
            assert_eq!(result["data"]["stopped"], first);
            let summary = assert_observation_only(&result);
            let evidence = &summary["evidence"];
            assert_eq!(evidence["releasedBuffers"], first);
            assert_eq!(evidence.get("sessionExpired"), Some(&json!(first.then_some(true))));
            assert_eq!(evidence["route"], "none");
            assert_eq!(evidence["dispatched"], false);
            assert_eq!(evidence["verified"], false);
            assert!(evidence.get("nativeHandlerRemovalAcknowledged").is_none());
        }
    }

    #[cfg(windows)]
    #[test]
    fn observation_stop_expired_lease_requires_cleanup_acknowledgement() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let mut expired = session();
        expired.native_uia = Some(uia_events::NativeSubscription::test_only_lease());
        store_then_expire(&runtime, expired);
        let failed = runtime.run_tool("observe.stop", &json!({"sessionId": "test"}));
        assert_eq!(failed["ok"], false);
        let evidence = &failed["evidence"];
        assert_eq!(evidence["nativeUiaEvents"]["callbacksCancelled"], true);
        assert_eq!(evidence["nativeHandlerRemovalAcknowledged"], false);
        assert_eq!(evidence["releasedBuffers"], false);
        assert_eq!(evidence["dispatched"], false);
        assert!(runtime.state.read().unwrap().sessions.contains_key("test"));
    }

    #[cfg(windows)]
    #[test]
    fn observation_stop_acknowledges_live_pending_cleanup_without_marking_session_expired() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let expires_at = now_ms().saturating_add(60_000);
        let (native, worker) = uia_events::NativeSubscription::test_only_cleanup_retry();
        assert!(runtime.retain_observation_cleanup(
            "live-start",
            expires_at,
            native,
        ));

        let failed = runtime.run_tool("observe.stop", &json!({"sessionId": "live-start"}));
        assert_eq!(failed["ok"], false);
        assert_eq!(failed["evidence"]["sessionExpired"], false);
        assert!(runtime.state.read().unwrap().pending_native_cleanup.contains_key("live-start"));

        let stopped = runtime.run_tool("observe.stop", &json!({"sessionId": "live-start"}));
        assert_eq!(stopped["ok"], true, "{stopped:?}");
        assert_eq!(stopped["data"]["stopped"], true);
        assert_eq!(stopped["evidence"]["sessionExpired"], false);
        assert_eq!(stopped["evidence"]["nativeHandlerRemovalAcknowledged"], true);
        assert!(runtime.state.read().unwrap().pending_native_cleanup.is_empty());
        assert_eq!(worker.join().unwrap(), 2);
    }

    #[cfg(windows)]
    #[test]
    fn observation_stop_retries_native_cleanup_after_expired_reads() {
        for reader in ["observe.snapshot", "observe.events"] {
            let runtime = Runtime::new(crate::types::RuntimeEnv::new());
            let (native, worker) = uia_events::NativeSubscription::test_only_cleanup_retry();
            let mut observed = session();
            observed.native_uia = Some(native.clone());
            store_then_expire(&runtime, observed);
            let failed = runtime.run_tool("observe.stop", &json!({"sessionId": "test"}));
            assert_eq!(failed["ok"], false);
            assert_eq!(failed["evidence"]["nativeHandlerRemovalAcknowledged"], false);
            assert_eq!(failed["evidence"]["releasedBuffers"], false);
            assert_eq!(failed["evidence"]["sessionExpired"], true);
            assert_eq!(runtime.run_tool(reader, &json!({"sessionId": "test"}))["ok"], false);
            assert!(runtime.state.read().unwrap().sessions.is_empty());
            assert!(runtime.state.read().unwrap().pending_native_cleanup.contains_key("test"));
            native.test_only_record("uia_structure_changed");
            assert_eq!(native.status()["eventsQueued"], 0);
            let stopped = runtime.run_tool("observe.stop", &json!({"sessionId": "test"}));
            assert_eq!(stopped["ok"], true, "{stopped:?}");
            assert_eq!(stopped["data"]["stopped"], true);
            let summary = assert_observation_only(&stopped);
            let evidence = &summary["evidence"];
            assert_eq!(evidence["nativeHandlerRemovalAcknowledged"], true);
            assert_eq!(evidence["releasedBuffers"], true);
            assert_eq!(evidence["sessionExpired"], true);
            assert_eq!(evidence["dispatched"], false);
            assert_eq!(evidence["verified"], false);
            assert!(evidence.as_object().unwrap().contains_key("foregroundPreserved"));
            assert!(evidence.as_object().unwrap().contains_key("cursorPreserved"));
            assert!(runtime.state.read().unwrap().pending_native_cleanup.is_empty());
            assert_eq!(runtime.run_tool("observe.stop", &json!({"sessionId": "test"}))["data"]["stopped"], false);
            assert_eq!(worker.join().unwrap(), 2);
        }
    }

    #[cfg(windows)]
    #[test]
    fn failed_native_registration_retains_cleanup_without_an_observation_session() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let (failure, worker) = uia_events::test_only_failed_subscription();
        let error = runtime.failed_observation_subscription(failure, "failed-start", 0, None);
        assert_eq!(error.message, "controlled partial registration failure");
        assert_eq!(error.payload["sessionId"], "failed-start");
        assert_eq!(error.payload["nativeCleanupRetryAvailable"], true);
        assert!(runtime.live_session("failed-start").is_none());
        assert!(runtime.state.read().unwrap().sessions.is_empty());
        runtime.store_session(session()).unwrap();
        let failed = runtime.run_tool("observe.stop", &json!({"sessionId": "failed-start"}));
        assert_eq!(failed["ok"], false);
        assert_eq!(failed["evidence"]["nativeHandlerRemovalAcknowledged"], false);
        assert_eq!(failed["evidence"]["sessionExpired"], true);
        let stopped = runtime.run_tool("observe.stop", &json!({"sessionId": "failed-start"}));
        assert_eq!(stopped["ok"], true, "{stopped:?}");
        assert_eq!(stopped["data"]["stopped"], true);
        assert_eq!(stopped["evidence"]["nativeHandlerRemovalAcknowledged"], true);
        assert_eq!(stopped["evidence"]["releasedBuffers"], true);
        assert_eq!(stopped["evidence"]["verified"], false);
        assert_eq!(worker.join().unwrap(), 2);
    }

    #[cfg(windows)]
    #[test]
    fn completed_native_cleanup_does_not_advertise_a_retry_handle() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let (native, worker) = uia_events::NativeSubscription::test_only_cleanup_retry();
        assert!(native.close().is_err());
        assert!(runtime.retain_observation_cleanup("finished-start", 0, native.clone()));
        assert!(native.close().is_ok());
        let error = runtime.failed_observation_subscription(uia_events::SubscriptionFailure {
            error: crate::providers::ProviderError::unavailable("controlled registration failure"),
            cleanup: Some(native),
        }, "finished-start", 0, None);
        assert_eq!(error.payload["nativeCleanupRetryAvailable"], false);
        assert!(runtime.state.read().unwrap().pending_native_cleanup.is_empty());
        assert_eq!(runtime.run_tool("observe.stop", &json!({"sessionId": "finished-start"}))["data"]["stopped"], false);
        assert_eq!(worker.join().unwrap(), 2);
    }

    #[cfg(windows)]
    #[test]
    fn native_cleanup_retry_leases_reject_new_native_observations() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for index in 0..crate::runtime::MAX_PENDING_NATIVE_CLEANUPS {
            assert!(runtime.retain_observation_cleanup(
                &format!("pending-{index}"),
                0,
                uia_events::NativeSubscription::test_only_lease(),
            ));
        }
        assert!(runtime.reserve_observation_cleanup().unwrap().is_none());
        assert_eq!(
            runtime.state.read().unwrap().pending_native_cleanup.len(),
            crate::runtime::MAX_PENDING_NATIVE_CLEANUPS,
        );

        let rejected = runtime.run_tool(
            "observe.start",
            &json!({
                "includeWindowSummary": false,
                "includeUiaEvents": true,
                "windowHandleHash": "window:test",
            }),
        );
        assert_eq!(rejected["ok"], false);
        assert_eq!(
            rejected["evidence"]["degradedReason"],
            "native_cleanup_retry_capacity_exhausted",
        );
        assert_eq!(rejected["evidence"]["sessionStored"], false);
        assert_eq!(rejected["evidence"]["nativeUiaSubscriptionAttempted"], false);
        assert_eq!(
            rejected["evidence"]["nativeCleanupLeaseLimit"],
            crate::runtime::MAX_PENDING_NATIVE_CLEANUPS,
        );
        assert_eq!(
            rejected["evidence"]["pendingNativeCleanupLimit"],
            crate::runtime::MAX_PENDING_NATIVE_CLEANUPS,
        );
        assert_eq!(
            rejected["error"]["nextAction"],
            NATIVE_CLEANUP_CAPACITY_NEXT_ACTION,
        );
    }

    #[cfg(windows)]
    #[test]
    fn active_native_observation_capacity_returns_recovery_for_active_leases() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for index in 0..crate::runtime::MAX_PENDING_NATIVE_CLEANUPS {
            let mut observed = session();
            observed.id = format!("active-{index}");
            observed.native_uia = Some(uia_events::NativeSubscription::test_only_lease());
            store_native_session(&runtime, observed);
        }

        let rejected = runtime.run_tool(
            "observe.start",
            &json!({
                "includeWindowSummary": false,
                "includeUiaEvents": true,
                "windowHandleHash": "window:new",
            }),
        );
        assert_eq!(rejected["ok"], false);
        assert_eq!(rejected["evidence"]["nativeUiaSubscriptionAttempted"], false);
        assert_eq!(
            rejected["evidence"]["nativeCleanupLeaseLimit"],
            crate::runtime::MAX_PENDING_NATIVE_CLEANUPS,
        );
        assert_eq!(
            rejected["error"]["nextAction"],
            NATIVE_CLEANUP_CAPACITY_NEXT_ACTION,
        );
    }

    #[test]
    fn cleanup_capacity_store_failure_exposes_aggregate_lease_limit_and_recovery() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let failed = runtime.observation_store_failure(
            &crate::catalog::tool_by_name("observe.start").unwrap(),
            now_ms(),
            SessionStoreFailure::CleanupCapacity(Box::new(session())),
            window::SessionSnapshot::capture(),
            None,
            None,
        );
        assert_eq!(failed["ok"], false);
        assert_eq!(
            failed["evidence"]["nativeCleanupLeaseLimit"],
            crate::runtime::MAX_PENDING_NATIVE_CLEANUPS,
        );
        assert_eq!(
            failed["evidence"]["pendingNativeCleanupLimit"],
            crate::runtime::MAX_PENDING_NATIVE_CLEANUPS,
        );
        assert_eq!(
            failed["error"]["nextAction"],
            NATIVE_CLEANUP_CAPACITY_NEXT_ACTION,
        );
    }

    #[cfg(windows)]
    #[test]
    fn full_native_cleanup_capacity_still_allows_lightweight_observations() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for index in 0..crate::runtime::MAX_PENDING_NATIVE_CLEANUPS {
            assert!(runtime.retain_observation_cleanup(
                &format!("pending-{index}"),
                0,
                uia_events::NativeSubscription::test_only_lease(),
            ));
        }
        let started = runtime.run_tool(
            "observe.start",
            &json!({"includeWindowSummary": false}),
        );
        assert_eq!(started["ok"], true, "{started:?}");
        let session_id = started["data"]["sessionId"].as_str().unwrap_or_default();
        assert!(!session_id.is_empty());
        let stopped = runtime.run_tool("observe.stop", &json!({"sessionId": session_id}));
        assert_eq!(stopped["ok"], true, "{stopped:?}");
    }

    #[cfg(windows)]
    #[test]
    fn reserved_native_cleanup_capacity_gives_recovery_without_a_session_id() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let _reservations: Vec<_> = (0..crate::runtime::MAX_PENDING_NATIVE_CLEANUPS)
            .map(|_| {
                runtime
                    .reserve_observation_cleanup()
                    .expect("runtime storage is available")
                    .expect("each in-flight reservation holds one capacity slot")
            })
            .collect();

        let rejected = runtime.run_tool(
            "observe.start",
            &json!({
                "includeWindowSummary": false,
                "includeUiaEvents": true,
                "windowHandleHash": "window:new",
            }),
        );
        assert_eq!(rejected["ok"], false);
        assert_eq!(
            rejected["evidence"]["degradedReason"],
            "native_cleanup_retry_capacity_exhausted",
        );
        assert!(rejected["evidence"].get("sessionId").is_none());
        assert!(rejected["error"]["nextAction"]
            .as_str()
            .unwrap()
            .contains("Use observe.list to recover retained session IDs"));
        assert!(rejected["error"]["nextAction"]
            .as_str()
            .unwrap()
            .contains("In-flight starts are not listed"));
        assert!(rejected["error"]["nextAction"]
            .as_str()
            .unwrap()
            .contains("wait for them to finish or for native cleanup to release capacity"));
    }

    #[test]
    fn unavailable_session_storage_must_not_report_a_created_session() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _state = runtime.state.write().unwrap();
            assert_ne!(0, 0, "controlled storage poison");
        }));
        let failed = runtime.run_tool("observe.start", &json!({"includeWindowSummary": false}));
        assert_eq!(failed["ok"], json!(false));
        assert_eq!(failed["error"]["code"], json!("provider_unavailable"));
        assert_eq!(failed["evidence"]["sessionStored"], json!(false));
        assert_eq!(failed["evidence"]["verified"], json!(false));
        assert!(failed["evidence"]["sessionId"].as_str().is_some());
        let stopped = runtime.run_tool("observe.stop", &json!({"sessionId": "test"}));
        assert_eq!(stopped["ok"], false);
        assert_eq!(stopped["error"]["code"], "provider_unavailable");
        assert_eq!(stopped["evidence"]["releasedBuffers"], false);
    }

    #[test]
    fn poisoned_storage_for_native_start_is_not_reported_as_capacity_exhaustion() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _state = runtime.state.write().unwrap();
            assert_ne!(0, 0, "controlled storage poison");
        }));

        let failed = runtime.run_tool(
            "observe.start",
            &json!({
                "includeWindowSummary": false,
                "includeUiaEvents": true,
                "windowHandleHash": "window:test",
            }),
        );
        assert_eq!(failed["ok"], false);
        assert_eq!(failed["error"]["code"], "provider_unavailable");
        assert_eq!(
            failed["evidence"]["degradedReason"],
            "observation_storage_unavailable",
        );
        assert_eq!(failed["evidence"]["sessionStored"], false);
        assert_eq!(failed["evidence"]["nativeUiaSubscriptionAttempted"], false);
        assert_eq!(failed["evidence"]["dispatched"], false);
        assert_eq!(failed["evidence"]["verified"], false);
        assert!(failed["evidence"].get("sessionId").is_none());
        assert!(failed["evidence"].get("nativeCleanupLeaseLimit").is_none());
        assert!(failed["evidence"].get("pendingNativeCleanupLimit").is_none());
        assert!(failed["error"]["nextAction"]
            .as_str()
            .unwrap()
            .contains("Restart the runtime before retrying observe.start"));
    }

    #[cfg(windows)]
    #[test]
    fn native_read_after_stop_or_expiry_leaves_signals_queued() {
        for expired in [true, false] {
            let runtime = Runtime::new(crate::types::RuntimeEnv::new());
            let native = uia_events::NativeSubscription::test_only_lease();
            native.test_only_record("uia_property_changed");
            let mut original = session();
            original.native_uia = Some(native.clone());
            original.push_event(JsonObject::new());
            store_native_session(&runtime, original);
            let mut held = runtime.live_session("test").unwrap();
            if expired {
                runtime.state.write().unwrap().sessions.get_mut("test").unwrap().expires_at = 0;
            } else {
                assert_eq!(runtime.delete_session("test"), Ok(Some(false)));
            }
            let failure = runtime
                .drain_native_events(&mut held, expired, None)
                .expect_err("session unavailable");
            assert_eq!(failure.code, "target_not_found");
            let evidence = failure.payload;
            assert_eq!(evidence["sessionId"], "test");
            assert_eq!(evidence["eventCursor"], 1);
            assert_eq!(evidence["windowRefreshApplied"], expired);
            assert_eq!(evidence["route"], "uia-native-events");
            assert_eq!(evidence["degradedReason"], "observation_session_unavailable");
            assert_eq!(evidence["nativeUiaEvents"]["callbacksCancelled"], true);
            assert_eq!(evidence["nativeUiaEvents"]["cleanupAcknowledgements"], 0);
            assert_eq!(evidence["nativeUiaEvents"]["eventsQueued"], 1);
            assert_eq!(native.status()["eventsQueued"], 1);
            for key in ["nativeEventBufferDrained", "dispatched", "verified"] {
                assert_eq!(evidence[key], false);
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn native_event_page_receipts_follow_rollover_only_after_a_successful_drain() {
        let tool = crate::catalog::tool_by_name("observe.events").unwrap();
        for failed in [false, true] {
            let runtime = Runtime::new(crate::types::RuntimeEnv::new());
            let native = uia_events::NativeSubscription::test_only_lease();
            let mut observed = session();
            for kind in [
                "window_opened",
                "frame_changed",
                "window_closed",
                "frame_capture_failed",
            ] {
                observed.push_event(json!({"type":kind}).as_object().unwrap().clone());
            }
            for _ in 4..ObservationSession::MAX_EVENTS {
                observed.push_event(JsonObject::new());
            }
            native.test_only_record("uia_property_changed");
            native.test_only_record("uia_structure_changed");
            if failed {
                native.test_only_poison_event_queue();
            }
            observed.native_uia = Some(native);
            store_native_session(&runtime, observed);
            let args = json!({"sessionId":"test", "refresh":false, "cursor":0, "limit":2});
            let result =
                runtime.observe_events_dispatch(&tool, now_ms(), args.as_object().unwrap());
            assert_eq!(result["ok"], !failed);
            let evidence = &result["evidence"];
            let page = if failed { evidence } else { &result["data"] };
            let cursor = if failed { 0 } else { 2 };
            assert_eq!(page["cursor"], cursor);
            assert_eq!(page["nextCursor"], cursor + 2);
            assert_eq!(page["droppedEvents"], cursor);
            assert_eq!(page["totalEvents"], ObservationSession::MAX_EVENTS + cursor);
            assert_eq!(evidence["nativeEventBufferDrained"], !failed);
            for (key, seq) in [("windowReceipts", cursor), ("frameReceipts", cursor + 1)] {
                let receipts = evidence[key].as_object().unwrap();
                assert_eq!(receipts.len(), 1);
                assert!(receipts.contains_key(&seq.to_string()));
            }
            if failed {
                assert_eq!(evidence["nativeUiaEvents"]["eventBufferAvailable"], false);
            } else {
                assert_eq!(evidence["bufferSize"], ObservationSession::MAX_EVENTS);
                assert_eq!(page["events"][0]["type"], "window_closed");
                assert_eq!(page["events"][1]["type"], "frame_capture_failed");
                assert_eq!(page["nativeUiaEvents"], evidence["nativeUiaEvents"]);
            }
        }
    }

    fn assert_observation_only(result: &JsonObject) -> JsonObject {
        let summary = crate::result::apply_evidence_level(result.clone(), Some("summary"), None);
        for view in [
            &result["data"],
            &result["evidence"],
            &summary["summary"],
            &summary["evidence"],
        ] {
            assert_eq!(view["dispatched"], false);
            assert_eq!(view["verified"], false);
        }
        summary
    }

    #[test]
    fn cached_snapshot_reports_observation_only_without_refresh_or_capture() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        runtime.store_session(session()).unwrap();
        let tool = crate::catalog::tool_by_name("observe.snapshot").unwrap();
        let args = json!({"sessionId": "test"});
        let snapshot =
            runtime.observe_snapshot_dispatch(&tool, now_ms(), args.as_object().unwrap());
        assert_eq!(snapshot["ok"], true);
        assert_eq!(snapshot["evidence"]["cacheOnly"], true);
        assert_eq!(snapshot["data"]["budgetUsage"]["screenshotsStarted"], 0);
        assert_observation_only(&snapshot);
    }

    #[test]
    fn cached_snapshot_rejects_ambiguous_reads_before_session_lookup() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for args in [
            json!({"sessionId":"missing", "cachedOnly":null}),
            json!({"sessionId":"missing", "cachedOnly":"true"}),
            json!({"sessionId":"missing", "cachedOnly":true, "refresh":true}),
            json!({"sessionId":"missing", "cachedOnly":true, "includeFrameDiff":true,
                   "windowHandleHash":"test", "minimizedStrategy":"background_wake"}),
        ] {
            let failure = runtime.run_tool("observe.snapshot", &args);
            assert_eq!(failure["error"]["code"], "validation_failed");
            assert_eq!(failure["evidence"]["inputPath"], "$.cachedOnly");
            for flag in ["windowRefreshApplied", "nativeEventBufferDrained", "captureAttempted", "minimizedWakeAttempted"] {
                assert_eq!(failure["evidence"][flag], false, "{args}: {flag}");
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn native_snapshot_and_events_assign_each_signal_once_in_queue_order() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let native = uia_events::NativeSubscription::test_only_lease();
        let mut original = session();
        original.native_uia = Some(native.clone());
        store_native_session(&runtime, original);
        native.test_only_record("uia_property_changed");
        let cached = runtime.run_tool("observe.snapshot", &json!({"sessionId":"test", "cachedOnly":true}));
        assert_eq!(cached["ok"], true);
        assert_eq!(cached["data"]["eventCursor"], 0);
        assert!(cached["data"].get("deltaEvents").is_none());
        let summary = assert_observation_only(&cached);
        assert_eq!(summary["summary"]["cachedOnly"], true);
        assert_eq!(summary["evidence"]["cacheOnly"], true);
        assert_eq!(summary["evidence"]["refreshed"], false);
        assert_eq!(summary["evidence"]["nativeEventBufferDrained"], false);
        let args = json!({"sessionId":"test", "refresh":false});
        let snapshot = runtime.observe_snapshot_dispatch(
            &crate::catalog::tool_by_name("observe.snapshot").unwrap(), now_ms(), args.as_object().unwrap(),
        );
        assert_eq!(snapshot["data"]["deltaEvents"][0]["seq"], 0);
        assert_eq!(snapshot["evidence"]["nativeEventBufferDrained"], true);
        let summary = assert_observation_only(&snapshot);
        assert_eq!(summary["evidence"]["nativeUiaReceipts"]["0"], snapshot["data"]["deltaEvents"][0]);
        native.test_only_record("uia_structure_changed");
        let tool = crate::catalog::tool_by_name("observe.events").unwrap();
        for _ in 0..2 {
            let page = runtime.observe_events_dispatch(&tool, now_ms(), args.as_object().unwrap());
            assert_eq!(page["data"]["totalEvents"], 2);
            assert_eq!(page["data"]["events"][0], snapshot["data"]["deltaEvents"][0]);
            assert_eq!(page["data"]["events"][1]["seq"], 1);
            assert_eq!(page["data"]["events"][1]["type"], "uia_structure_changed");
            assert_eq!(page["data"]["events"][1]["verified"], false);
            assert_eq!(page["evidence"]["nativeUiaEvents"]["eventsQueued"], 0);
            assert_eq!(page["evidence"]["windowRefreshApplied"], false);
        }
        for cursor in 0..=2 {
            let page = runtime.run_tool("observe.events", &json!({"sessionId":"test","cursor":cursor,"limit":1}));
            let summary = crate::result::apply_evidence_level(page.clone(), None, None);
            assert!(summary.get("data").is_none());
            let evidence = &summary["evidence"];
            if cursor == 2 {
                assert!(evidence.get("nativeUiaReceipts").is_none());
            } else {
                let receipts = evidence["nativeUiaReceipts"].as_object().unwrap();
                assert_eq!(receipts.len(), 1);
                assert_eq!(receipts[&cursor.to_string()], page["data"]["events"][0]);
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn session_removal_cancels_native_callbacks_with_outstanding_observation_clones() {
        for removal in ["evict", "expire_read", "expire_update", "prune", "delete"] {
            let runtime = Runtime::new(crate::types::RuntimeEnv::new());
            let native = uia_events::NativeSubscription::test_only_lease();
            let mut original = session();
            original.id = "native-lifecycle".to_string();
            original.expires_at = now_ms() + 60_000;
            original.native_uia = Some(native.clone());
            store_native_session(&runtime, original);
            let held = runtime.live_session("native-lifecycle").unwrap();
            if removal.starts_with("expire") || removal == "prune" {
                runtime.state.write().unwrap().sessions
                    .get_mut("native-lifecycle").unwrap().expires_at = now_ms() - 1;
            }
            match removal {
                "evict" => {
                    for index in 0..super::super::MAX_SESSIONS {
                        let mut fresh = session();
                        fresh.id = format!("fresh-{index}");
                        runtime.store_session(fresh).unwrap();
                    }
                }
                "expire_read" => assert!(runtime.live_session("native-lifecycle").is_none()),
                "expire_update" => assert!(runtime.update_session("native-lifecycle", |_| {}).is_none()),
                "prune" => runtime.store_session(session()).unwrap(),
                "delete" => assert!(runtime.delete_session("native-lifecycle").unwrap().is_some()),
                _ => unreachable!(),
            }
            assert!(runtime.live_session("native-lifecycle").is_none());
            assert_eq!(native.status()["callbacksCancelled"], json!(true), "{removal}");
            assert_eq!(held.native_uia.unwrap().status()["callbacksCancelled"], json!(true));
            assert_eq!(native.status()["registrationAttempts"], json!(0));
            assert_eq!(native.status()["cleanupAcknowledgements"], json!(0));
            assert!(runtime.state.read().unwrap().pending_native_cleanup.contains_key("native-lifecycle"), "{removal}");
            let retry = runtime.run_tool("observe.stop", &json!({"sessionId": "native-lifecycle"}));
            assert_eq!(retry["ok"], false, "{removal}");
            assert_eq!(retry["evidence"]["nativeHandlerRemovalAcknowledged"], false);
            assert_eq!(retry["evidence"]["releasedBuffers"], false);
        }
    }

    #[cfg(windows)]
    #[test]
    fn native_observation_registration_failure_retains_route_and_session_samples() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let failed = runtime.run_tool("observe.start", &json!({
            "includeUiaEvents": true, "includeWindowSummary": false,
            "hints": {"windowHandleHash": "nonexistent-native-target"},
        }));
        assert_eq!(failed["error"]["code"], json!("target_not_found"), "{failed:?}");
        assert_eq!(failed["evidence"]["route"], json!("uia-native-events"));
        assert_eq!(failed["evidence"]["nativeUiaSubscriptionAttempted"], true);
        for key in ["sessionStored", "windowEnumerationAttempted", "captureAttempted", "dispatched"] {
            assert_eq!(failed["evidence"][key], false);
        }
        assert_eq!(failed["evidence"]["verified"], json!(false));
        assert_eq!(failed["evidence"]["fallbackAttempted"], json!(false));
        assert_eq!(failed["evidence"]["minimizedWakeAttempted"], json!(false));
        assert_eq!(failed["evidence"]["nativeUiaEvents"]["registrationAttempts"], json!(0));
        assert_eq!(failed["evidence"]["nativeUiaEvents"]["pendingHandlerCount"], json!(0));
        assert_eq!(failed["evidence"]["nativeUiaEvents"]["registrationState"], json!("failed"));
        assert!(failed["evidence"].as_object().unwrap().contains_key("foregroundPreserved"));
        assert!(failed["evidence"].as_object().unwrap().contains_key("cursorPreserved"));
        assert!(runtime.state.read().unwrap().sessions.is_empty());
    }

    fn win(hash: &str, title: &str, minimized: bool, left: i32) -> JsonObject {
        let mut obj = JsonObject::new();
        obj.insert("windowHandleHash".to_string(), json!(hash));
        obj.insert("title".to_string(), json!(title));
        obj.insert("minimized".to_string(), json!(minimized));
        obj.insert(
            "bounds".to_string(),
            json!({ "left": left, "top": 0, "width": 400, "height": 300 }),
        );
        obj
    }

    #[test]
    fn diff_window_summaries_emits_all_incremental_event_types() {
        let prev = vec![
            win("h1", "Editor - a.rs", false, 10),
            win("h2", "Old Dialog", false, 50),
        ];
        let curr = vec![
            win("h1", "Editor - b.rs", true, 40),
            win("h3", "New Window", false, 100),
        ];
        let events = diff_window_summaries(&prev, &curr, true, true, Some("h1"), Some("h3"), 12345);
        let types: HashSet<&str> = events
            .iter()
            .filter_map(|e| e.get("type").and_then(Value::as_str))
            .collect();
        assert!(types.contains("active_window_changed"));
        assert!(types.contains("window_opened"));
        assert!(types.contains("window_closed"));
        assert!(types.contains("window_title_changed"));
        assert!(types.contains("window_minimized_changed"));
        assert!(types.contains("window_bounds_changed"));
        assert!(events.iter().all(|event| event.get("verified") == Some(&json!(false))));
    }

    #[test]
    fn window_change_pages_keep_stable_sequences_for_simultaneous_deltas() {
        let mut prev = [
            win("d", "Closed D", false, 10),
            win("a", "Old title", false, 10),
            win("b", "Closed B", false, 10),
        ];
        let mut curr = [
            win("e", "Opened E", false, 10),
            win("c", "Opened C", false, 10),
            win("a", "New title", true, 10),
        ];
        let expected = [
            ("active_window_changed", "c"),
            ("window_title_changed", "a"),
            ("window_minimized_changed", "a"),
            ("window_opened", "c"),
            ("window_opened", "e"),
            ("window_closed", "b"),
            ("window_closed", "d"),
        ];
        for _ in 0..2 {
            let mut observed = session();
            for event in diff_window_summaries(&prev, &curr, true, true, Some("d"), Some("c"), 42) {
                observed.push_event(event);
            }
            assert_eq!(observed.cursor, expected.len());
            for (seq, (kind, hash)) in expected.iter().enumerate() {
                let (cursor, page) = observation_event_page(&observed, seq, 1);
                assert_eq!(cursor, seq);
                assert_eq!(page[0]["seq"], seq);
                assert_eq!(page[0]["type"], *kind);
                assert_eq!(page[0]["windowHandleHash"], *hash);
            }
            prev.reverse();
            curr.reverse();
        }
    }

    #[test]
    fn partial_window_summaries_do_not_invent_open_close_or_focus_changes() {
        let prev = vec![win("old", "Old", false, 10)];
        let curr = vec![win("new", "New", false, 20)];
        let events = diff_window_summaries(&prev, &curr, false, false, Some("old"), None, 1);
        let types: HashSet<&str> = events.iter()
            .filter_map(|event| event.get("type").and_then(Value::as_str)).collect();
        assert!(types.contains("window_observed"));
        assert!(types.contains("window_observation_unavailable"));
        assert!(types.contains("active_window_unavailable"));
        assert!(!types.contains("window_opened"));
        assert!(!types.contains("window_closed"));
        assert!(!types.contains("active_window_changed"));

        let recovered = diff_window_summaries(&curr, &curr, false, true, None, Some("new"), 2);
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0]["type"], json!("active_window_observed"));
    }

    #[test]
    fn incomplete_refresh_reports_missing_windows_once_even_after_recovery() {
        let mut observed = session();
        observed.window_summary = vec![win("a", "Old A", false, 10), win("b", "Old B", false, 20)];
        observed.window_summary_complete = true;
        let start = Instant::now();
        for (offset, windows, complete) in [
            (1, vec![], false),
            (2, vec![], false),
            (3, vec![win("b", "Returned", false, 20)], true),
        ] {
            let (events, applied) = refresh_window_summary(
                &mut observed, WindowSummary { windows, complete }, None,
                offset as i64, start + Duration::from_millis(offset),
            );
            assert!(applied);
            observed.push_events(events, None);
        }
        assert_eq!(observed.cursor, 3);
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        runtime.store_session(observed).unwrap();
        for (cursor, hash, kind) in [
            (0, "a", "window_observation_unavailable"),
            (1, "b", "window_observation_unavailable"),
            (2, "b", "window_observed"),
        ] {
            let page = runtime.run_tool("observe.events", &json!({
                "sessionId":"test", "cursor":cursor, "limit":1
            }));
            assert_eq!(page["data"]["nextCursor"], cursor + 1);
            assert_eq!(page["data"]["windowSummaryComplete"], true);
            assert_eq!(page["data"]["events"][0]["type"], kind);
            let summary = crate::result::apply_evidence_level(page, None, None);
            let receipts = summary["evidence"]["windowReceipts"].as_object().unwrap();
            assert_eq!(receipts.len(), 1);
            let receipt = &receipts[&cursor.to_string()];
            assert_eq!(receipt["type"], kind);
            assert_eq!(receipt["windowHandleHash"], hash);
            assert_eq!(receipt["verified"], false);
            if cursor < 2 {
                assert_eq!(receipt["timestampMs"], 1);
                assert_eq!(receipt["windowSummaryComplete"], false);
                assert!(receipt.get("title").is_none());
            }
        }
    }

    #[test]
    fn missing_and_recovered_geometry_do_not_verify_a_window_bounds_change() {
        let known = win("one", "One", false, 10);
        let mut missing = known.clone();
        missing.remove("bounds");
        missing.insert("geometryComplete".to_string(), json!(false));
        missing.insert("geometryErrors".to_string(), json!(["capture_bounds_unavailable"]));
        missing.insert("geometryCoordinateSpace".to_string(), json!("physical_screen"));
        let lost = diff_window_summaries(
            std::slice::from_ref(&known), std::slice::from_ref(&missing),
            true, true, None, None, 1,
        );
        assert_eq!(lost.len(), 1);
        assert_eq!(lost[0]["type"], json!("window_bounds_unavailable"));
        assert_eq!(lost[0]["bounds"], Value::Null);
        assert_eq!(lost[0]["geometryErrors"], json!(["capture_bounds_unavailable"]));
        assert_eq!(lost[0]["verified"], json!(false));
        let recovered = diff_window_summaries(
            std::slice::from_ref(&missing), &[win("one", "One", false, 20)],
            true, true, None, None, 2,
        );
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0]["type"], json!("window_bounds_observed"));
        assert_eq!(recovered[0]["verified"], json!(false));
        assert!(diff_window_summaries(
            std::slice::from_ref(&missing), std::slice::from_ref(&missing),
            true, true, None, None, 3,
        ).is_empty());
        let summary = summarize_window_list(&json!({
            "windows": [missing], "observationCompleted": true,
        }).as_object().unwrap().clone()).unwrap();
        assert!(summary.complete, "membership completeness is separate from geometry availability");
        assert_eq!(summary.windows[0]["geometryComplete"], json!(false));
        assert_eq!(summary.windows[0]["geometryErrors"], json!(["capture_bounds_unavailable"]));
        assert_eq!(summary.windows[0]["geometryCoordinateSpace"], json!("physical_screen"));
    }

    #[test]
    fn window_summary_failure_keeps_route_and_reports_skipped_capture_and_event_reads() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for name in ["observe.snapshot", "observe.events"] {
            let tool = crate::catalog::tool_by_name(name).unwrap();
            let mut error = crate::providers::ProviderError::unavailable("Enumeration failed");
            error.payload.insert("route".into(), json!("win32-window-list"));
            error.payload.insert("enumerationScope".into(), json!("visible_titled_top_level"));
            let result = runtime.summary_refresh_failure(&tool, now_ms(), error);
            let result = crate::result::apply_evidence_level(result, Some("summary"), None);
            assert_eq!(result["error"]["code"], "provider_unavailable");
            let evidence = &result["evidence"];
            assert_eq!(evidence["route"], "win32-window-list");
            assert_eq!(evidence["enumerationScope"], "visible_titled_top_level");
            assert_eq!(evidence["degradedReason"], "window_enumeration_failed");
            assert_eq!(evidence["windowEnumerationAttempted"], true);
            assert_eq!(evidence["captureRoute"], "none");
            assert_eq!(evidence.get("visualChangeObserved"), Some(&Value::Null));
            for key in ["captureAttempted", "minimizedWakeAttempted", "minimizedWakeApplied",
                "windowRefreshApplied", "nativeEventBufferDrained", "observationCompleted", "dispatched", "verified"] {
                assert_eq!(evidence[key], false, "{name}/{key}");
            }
        }
    }

    #[test]
    fn window_summary_retains_completeness_and_rejects_invalid_provider_output() {
        let summary = summarize_window_list(&json!({
            "windows": [win("one", "One", false, 0)],
            "observationCompleted": false,
        }).as_object().unwrap().clone()).unwrap();
        assert_eq!(summary.windows.len(), 1);
        assert!(!summary.complete);
        for invalid in [json!({}), json!({"windows": [null]}), json!({"windows": [{}]})] {
            assert!(summarize_window_list(invalid.as_object().unwrap()).is_err());
        }
    }

    #[test]
    fn active_window_hash_uses_the_native_active_payload_and_reports_missing_samples() {
        let active = json!({"active": {"windowHandleHash": "native"}, "window": {"windowHandleHash": "wrong"}});
        assert_eq!(active_window_hash(active.as_object().unwrap()).as_deref(), Some("native"));
        assert_eq!(active_window_hash(json!({"active": null}).as_object().unwrap()), None);
        let mut payload = JsonObject::new();
        attach_active_window_observation(&mut payload, None);
        assert_eq!(payload["activeWindowHash"], Value::Null);
        assert_eq!(payload["activeWindowObservationStatus"], json!("unavailable"));
    }

    fn session() -> ObservationSession {
        ObservationSession {
            id: "test".to_string(), created_at: 1, last_refreshed_at: 1, expires_at: i64::MAX,
            cursor: 0, dropped_events: 0, events: Vec::new(), hints: JsonObject::new(),
            window_summary: Vec::new(), window_summary_complete: false, active_window_hash: None,
            last_window_observed_at: None,
            last_frame_hash: None, last_frame_window_hash: None, last_frame_route: None, screenshots_started: 0,
            capture_attempts: 0, capture_attempts_unknown: 0,
            #[cfg(windows)]
            last_frame_identity: None,
            last_frame_composed_100ns: None,
            last_frame_observed_at: None,
            native_uia: None,
        }
    }

    #[test]
    fn observation_list_pages_metadata_without_extending_or_consuming_sessions() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let empty = runtime.run_tool("observe.list", &json!({}));
        assert_eq!(empty["data"]["total"], 0);
        assert_eq!(empty["data"]["sessions"], json!({}));
        assert!(empty["data"].get("nextOffset").is_none());
        let mut live = session();
        live.id = "b-live".into();
        live.hints.insert("privateHint".into(), json!("synthetic-private-hint"));
        live.push_event(json!({"privateEvent":"synthetic-private-event"}).as_object().unwrap().clone());
        let mut expired = session();
        expired.id = "a-expired".into();
        expired.expires_at = 0;
        {
            let mut state = runtime.state.write().unwrap();
            state.sessions.insert(live.id.clone(), live);
            state.sessions.insert(expired.id.clone(), expired);
        }
        let first = runtime.run_tool("observe.list", &json!({"limit":1.0}));
        assert_eq!(first["ok"], true);
        assert_eq!(first["data"]["total"], 2);
        assert_eq!(first["data"]["sessions"]["a-expired"]["state"], "expired");
        assert_eq!(first["data"]["nextOffset"], 1);
        let second = runtime.run_tool("observe.list", &json!({"offset":1, "limit":1}));
        assert_eq!(second["data"]["sessions"], json!({"b-live":{
            "state":"unexpired", "expiresAt":i64::MAX, "nativeSubscriptionRetained":false
        }}));
        assert_eq!(second["data"]["truncated"], false);
        assert!(second["data"].get("nextOffset").is_none());
        let summary = crate::result::apply_evidence_level(second, None, None);
        assert_eq!(summary["summary"]["sessions"]["b-live"]["state"], "unexpired");
        let serialized = serde_json::to_string(&first).unwrap();
        assert!(!serialized.contains("synthetic-private"));
        for key in ["nativeEventBufferDrained", "nativeCleanupAttempted", "ttlExtended", "captureAttempted", "dispatched"] {
            assert_eq!(first["evidence"][key], false);
        }
        let state = runtime.state.read().unwrap();
        assert_eq!(state.sessions.len(), 2); // listing does not prune expired entries
        let live = &state.sessions["b-live"];
        assert_eq!((live.expires_at, live.cursor, live.events.len()), (i64::MAX, 1, 1));
        assert_eq!(live.hints["privateHint"], "synthetic-private-hint");
    }

    #[test]
    fn observation_list_rejects_invalid_pages_and_reports_storage_failure() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for (args, path) in [
            (json!({"limit":0}), "$.limit"), (json!({"limit":65}), "$.limit"),
            (json!({"limit":null}), "$.limit"), (json!({"offset":-1}), "$.offset"),
            (json!({"offset":1.5}), "$.offset"), (json!({"offset":129}), "$.offset"),
            (json!({"offset":false}), "$.offset"), (json!({"sessionId":"x"}), "$.sessionId"),
        ] {
            let result = runtime.run_tool("observe.list", &args);
            assert_eq!(result["error"]["code"], "validation_failed");
            assert_eq!(result["evidence"]["inputPath"], path);
            assert_eq!(result["evidence"]["sessionRegistryRead"], false);
        }
        assert_eq!(runtime.run_tool("observe.list", &json!({"offset":128}))["data"]["count"], 0);
        let _ = std::panic::catch_unwind(|| {
            let _guard = runtime.state.write().unwrap();
            panic!("synthetic storage failure");
        });
        let failed = runtime.run_tool("observe.list", &json!({}));
        assert_eq!(failed["error"]["code"], "provider_unavailable");
        assert_eq!(failed["evidence"]["sessionRegistryRead"], false);
        assert!(failed.get("data").is_none());
    }

    #[cfg(windows)]
    #[test]
    fn observation_list_keeps_native_cleanup_retry_ids_without_status_reads() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let subscription = uia_events::NativeSubscription::test_only_lease();
        runtime.state.write().unwrap().pending_native_cleanup.insert("retry".into(), super::super::PendingNativeCleanup {
            expires_at:0, subscription:subscription.clone(),
        });
        let result = runtime.run_tool("observe.list", &json!({}));
        assert_eq!(result["data"]["sessions"]["retry"], json!({
            "state":"cleanup_retained", "expiresAt":0, "nativeSubscriptionRetained":true
        }));
        assert_eq!(result["evidence"]["nativeCleanupAttempted"], false);
        assert!(runtime.state.read().unwrap().pending_native_cleanup.contains_key("retry"));
        assert!(subscription.signal_cursor().is_ok());
    }

    fn store_native_session(runtime: &Runtime, observed: ObservationSession) {
        let mut reservation = runtime.reserve_observation_cleanup()
            .expect("test runtime storage is available")
            .expect("test native session reserves cleanup capacity");
        runtime.store_session_with_reservation(observed, Some(&mut reservation)).unwrap();
    }

    #[test]
    fn event_batches_keep_complete_snapshot_deltas_and_bound_the_cached_page() {
        let capacity = ObservationSession::MAX_EVENTS;
        for count in [0, 1, capacity, capacity + 1] {
            let mut observed = session();
            for _ in 0..capacity {
                observed.push_event(JsonObject::new());
            }
            let mut delta = Vec::new();
            observed.push_events([JsonObject::new()], Some(&mut delta));
            let events = (0..count).map(|index| {
                JsonObject::from_iter([("index".into(), json!(index)), ("seq".into(), json!(-1))])
            });
            observed.push_events(events, Some(&mut delta));

            assert_eq!(delta.len(), count + 1);
            assert_eq!(delta[0]["seq"], capacity);
            for (index, event) in delta[1..].iter().enumerate() {
                assert_eq!(event["index"], index);
                assert_eq!(event["seq"], capacity + 1 + index);
            }
            assert_eq!(observed.cursor, capacity + 1 + count);
            assert_eq!(observed.dropped_events, count + 1);
            let (first, page) = observation_event_page(&observed, 0, capacity);
            assert_eq!(first, count + 1);
            assert_eq!(page.len(), capacity);
            for (offset, event) in page.iter().enumerate() {
                assert_eq!(event["seq"], first + offset);
            }
            assert_eq!(page.last(), delta.last());
        }
    }

    #[test]
    fn event_pagination_preserves_integral_json_number_values() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.events").unwrap();
        let mut observed = session();
        for index in 0..3 {
            observed.push_event(json!({ "type": "synthetic", "index": index }).as_object().cloned().unwrap());
        }
        runtime.store_session(observed).unwrap();
        for (cursor, limit) in [
            (json!(1), json!(1)), (json!(1.0), json!(1.0)),
            (json!(1.0), json!(1)), (json!(1), json!(1.0)),
        ] {
            let args = json!({ "sessionId": "test", "cursor": cursor, "limit": limit, "refresh": false });
            let result = runtime.observe_events_dispatch(&tool, now_ms(), args.as_object().unwrap());
            assert_eq!(result["ok"], json!(true), "{result:?}");
            assert_eq!(result["data"]["cursor"], json!(1));
            assert_eq!(result["data"]["nextCursor"], json!(2));
            let events = result["data"]["events"].as_array().unwrap();
            assert_eq!(events.len(), 1, "{args}");
            assert_eq!(events[0]["seq"], json!(1));
            assert_eq!(runtime.live_session("test").unwrap().cursor, 3);
        }
    }

    #[test]
    fn event_pagination_rejects_invalid_arguments_before_session_lookup() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.events").unwrap();
        for (field, values) in [
            ("cursor", vec![Value::Null, json!(true), json!("1"), json!(0.5), json!(-1)]),
            ("limit", vec![Value::Null, json!(true), json!("1"), json!(1.5), json!(0), json!(101)]),
            ("cachedOnly", vec![Value::Null, json!("true"), json!(1), json!(true)]),
        ] {
            for value in values {
                let mut args = json!({ "sessionId": "must-not-be-read", "refresh": true }).as_object().cloned().unwrap();
                args.insert(field.to_string(), value.clone());
                let result = runtime.observe_events_dispatch(&tool, now_ms(), &args);
                assert_eq!(result["error"]["code"], json!("validation_failed"), "{field}: {value}; {result:?}");
                assert_eq!(result["evidence"]["inputPath"], json!(format!("$.{field}")));
                assert_eq!(result["evidence"]["windowRefreshApplied"], json!(false));
                assert_eq!(result["evidence"]["nativeEventBufferDrained"], json!(false));
                assert_eq!(result["evidence"]["captureAttempted"], json!(false));
                assert_eq!(result["evidence"]["verified"], json!(false));
            }
        }
    }

    #[test]
    fn event_pagination_clips_old_and_future_cursors_without_changing_page_size() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.events").unwrap();
        let mut observed = session();
        for index in 0..3 {
            observed.push_event(json!({ "type": "synthetic", "index": index }).as_object().cloned().unwrap());
        }
        observed.events.remove(0);
        observed.dropped_events = 1;
        observed.window_summary_complete = true;
        observed.active_window_hash = Some("active".into());
        runtime.store_session(observed).unwrap();
        let args = json!({ "sessionId": "test", "cursor": 0.0, "limit": 1.0 });
        let first = runtime.observe_events_dispatch(&tool, now_ms(), args.as_object().unwrap());
        assert_eq!(first["data"]["cursor"], json!(1));
        assert_eq!(first["data"]["missedEvents"], 1);
        assert_eq!(first["evidence"]["bufferSize"], 2);
        assert_eq!(first["data"]["windowSummaryComplete"], true);
        assert_eq!(first["data"]["activeWindowHash"], "active");
        let resume = json!({ "sessionId": "test", "cursor": first["data"]["nextCursor"] });
        let resumed = runtime.observe_events_dispatch(&tool, now_ms(), resume.as_object().unwrap());
        assert_eq!(resumed["data"]["droppedEvents"], 1);
        assert_eq!(resumed["data"]["missedEvents"], 0);
        assert_eq!(first["data"]["nextCursor"], json!(2));
        assert_eq!(first["data"]["events"].as_array().unwrap().len(), 1);
        assert_eq!(first["data"]["events"][0]["seq"], json!(1));
        for cursor in [json!(100.0), json!(usize::MAX)] {
            let args = json!({ "sessionId": "test", "cursor": cursor, "limit": 1.0 });
            let page = runtime.observe_events_dispatch(&tool, now_ms(), args.as_object().unwrap());
            assert_eq!(page["data"]["cursor"], json!(3));
            assert_eq!(page["data"]["missedEvents"], 0);
            assert_eq!(page["data"]["nextCursor"], json!(3));
            assert!(page["data"]["events"].as_array().unwrap().is_empty());
        }
        let defaults = json!({ "sessionId": "test" });
        let page = runtime.observe_events_dispatch(&tool, now_ms(), defaults.as_object().unwrap());
        assert_eq!(page["data"]["cursor"], json!(1));
        assert_eq!(page["data"]["nextCursor"], json!(3));
        assert_eq!(page["data"]["events"].as_array().unwrap().len(), 2);
        let retained = runtime.live_session("test").unwrap();
        assert_eq!((retained.cursor, retained.dropped_events, retained.events.len()), (3, 1, 2));
    }

    #[test]
    fn window_receipts_preserve_changes_only_on_the_requested_event_page() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let mut observed = session();
        observed.push_event(json!({"type":"window_opened", "title":"dropped"}).as_object().unwrap().clone());
        observed.push_event(json!({"type":"frame_capture_failed"}).as_object().unwrap().clone());
        for event in diff_window_summaries(
            &[win("shared", "Before", false, 10), win("closed", "Closed", false, 20)],
            &[win("shared", "After", true, 30), win("opened", "Opened", false, 40)],
            true, true, Some("closed"), Some("opened"), 12345,
        ) {
            observed.push_event(event);
        }
        observed.push_event(json!({"type":"uia_property_changed"}).as_object().unwrap().clone());
        observed.events.remove(0);
        observed.dropped_events = 1;
        runtime.store_session(observed).unwrap();
        let read = |cursor, limit, level| crate::result::apply_evidence_level(
            runtime.run_tool("observe.events", &json!({"sessionId":"test", "cursor":cursor, "limit":limit})),
            Some(level), None,
        );
        let raw = read(0, 100, "standard");
        let summary = read(0, 100, "summary");
        assert!(summary.get("data").is_none());
        assert_eq!(summary["summary"]["eventsCount"], 8);
        assert_eq!(summary["summary"]["missedEvents"], 1);
        let receipts = summary["evidence"]["windowReceipts"].as_object().unwrap();
        assert_eq!(receipts.len(), 6);
        let by_type = |kind| receipts.values().find(|receipt| receipt["type"] == kind).unwrap();
        assert_eq!(by_type("active_window_changed")["previousWindowHandleHash"], "closed");
        assert_eq!(by_type("active_window_changed")["windowHandleHash"], "opened");
        assert_eq!(by_type("window_opened")["title"], "Opened");
        assert_eq!(by_type("window_closed")["windowHandleHash"], "closed");
        assert_eq!(by_type("window_title_changed")["previousTitle"], "Before");
        assert_eq!(by_type("window_title_changed")["title"], "After");
        assert_eq!(by_type("window_minimized_changed")["minimized"], true);
        assert_eq!(by_type("window_bounds_changed")["bounds"]["left"], 30);
        for receipt in receipts.values() {
            assert_eq!(receipt["timestampMs"], 12345);
            assert_eq!(receipt["verified"], false);
            assert_eq!(receipt["changeBasis"], "window_summary_comparison");
            assert_eq!(receipt["enumerationScope"], "visible_titled_top_level");
        }
        let mut seen = HashSet::new();
        let mut cursor = 0;
        loop {
            let page = read(cursor, 2, "summary");
            let current = page["summary"]["cursor"].as_u64().unwrap() as usize;
            let next = page["summary"]["nextCursor"].as_u64().unwrap() as usize;
            if let Some(page_receipts) = page["evidence"]["windowReceipts"].as_object() {
                for (key, receipt) in page_receipts {
                    let seq: usize = key.parse().unwrap();
                    assert!((current..next).contains(&seq));
                    assert!(seen.insert(seq));
                    let original = raw["data"]["events"].as_array().unwrap().iter()
                        .find(|event| event["seq"] == seq).unwrap();
                    assert_eq!(receipt["type"], original["type"]);
                    assert_eq!(receipt["windowHandleHash"], original["windowHandleHash"]);
                }
            }
            if next == current { break; }
            cursor = next;
        }
        assert_eq!(seen.len(), 6);
        for (cursor, limit) in [(0, 1), (8, 1), (99, 1)] {
            assert!(read(cursor, limit, "summary")["evidence"].get("windowReceipts").is_none());
        }
        let retained = runtime.live_session("test").unwrap();
        assert_eq!((retained.cursor, retained.dropped_events, retained.events.len()), (9, 1, 8));
    }

    #[test]
    fn window_receipts_survive_snapshot_capture_failure_and_preserve_unavailable_state() {
        let known = win("one", "One", false, 10);
        let mut missing = known.clone();
        missing.remove("bounds");
        missing.insert("geometryComplete".into(), json!(false));
        missing.insert("geometryErrors".into(), json!(["window_rect_unavailable"]));
        missing.insert("geometryCoordinateSpace".into(), json!("physical_screen"));
        let mut observed = session();
        for event in diff_window_summaries(
            std::slice::from_ref(&known), std::slice::from_ref(&missing), true, false, Some("one"), None, 1,
        ).into_iter().chain(diff_window_summaries(
            &[missing], std::slice::from_ref(&known), false, true, None, Some("one"), 2,
        )) {
            observed.push_event(event);
        }
        observed.window_summary = vec![known];
        let latest = Instant::now();
        observed.last_window_observed_at = Some(latest);
        let (discarded, applied) = refresh_window_summary(
            &mut observed, WindowSummary {windows:Vec::new(), complete:false}, None, 0,
            latest - Duration::from_millis(1),
        );
        assert!(!applied);
        for event in discarded { observed.push_event(event); }
        let data = json!({"deltaEvents":observed.events, "deltaEventCount":observed.events.len()})
            .as_object().unwrap().clone();
        let tool = crate::catalog::tool_by_name("observe.snapshot").unwrap();
        for failed in [false, true] {
            let result = finish_snapshot(
                &tool, now_ms(), data.clone(), JsonObject::new(), None,
                failed.then(|| crate::providers::ProviderError::unavailable("Controlled capture failure")),
            );
            let summary = assert_observation_only(&result);
            assert_eq!(summary["ok"], !failed);
            let receipts = summary["evidence"]["windowReceipts"].as_object().unwrap();
            assert_eq!(receipts.len(), 5);
            let by_type = |kind| receipts.values().find(|receipt| receipt["type"] == kind).unwrap();
            assert_eq!(by_type("active_window_unavailable")["windowHandleHash"], Value::Null);
            assert_eq!(by_type("active_window_observed")["windowHandleHash"], "one");
            assert_eq!(by_type("window_bounds_unavailable")["bounds"], Value::Null);
            assert_eq!(by_type("window_bounds_unavailable")["geometryComplete"], false);
            assert_eq!(by_type("window_bounds_unavailable")["geometryErrorsCount"], 1);
            assert_eq!(by_type("window_bounds_unavailable")["geometryCoordinateSpace"], "physical_screen");
            assert_eq!(by_type("window_bounds_observed")["bounds"]["left"], 10);
            assert_eq!(by_type("window_observation_discarded")["windowSummaryComplete"], false);
            assert_eq!(by_type("window_observation_discarded")["discardedReason"], "newer_window_summary_already_applied");
            assert!(receipts.values().all(|receipt| receipt["verified"] == false));
            assert!(receipts.values().all(|receipt| receipt["type"] != "window_closed"));
            let standard = finish_snapshot(&tool, now_ms(), data.clone(), JsonObject::new(), None, None);
            let standard_receipts = &standard["evidence"]["windowReceipts"];
            let unavailable = standard_receipts.as_object().unwrap().values()
                .find(|receipt| receipt["type"] == "window_bounds_unavailable").unwrap();
            assert_eq!(unavailable["geometryErrors"], json!(["window_rect_unavailable"]));
        }
        let empty = finish_snapshot(&tool, now_ms(), JsonObject::new(), JsonObject::new(), None, None);
        assert!(empty["evidence"].get("windowReceipts").is_none());
    }

    #[cfg(windows)]
    #[test]
    fn workflow_native_drain_consumes_key_but_cached_reads_do_not() {
        let mut env = crate::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        let runtime = Runtime::new(env);
        let mut observed = session();
        observed.native_uia = Some(uia_events::NativeSubscription::test_only_lease());
        store_native_session(&runtime, observed);
        for (tool, cached) in [
            ("observe.events", true), ("observe.events", false),
            ("observe.snapshot", true), ("observe.snapshot", false),
        ] {
            let plan = json!({
                "idempotencyKey": format!("observe-drain-{tool}-{cached}"),
                "steps": [
                    {"tool":tool, "arguments":{"sessionId":"test", "cachedOnly":cached}},
                    {"tool":"observe.events", "arguments":{"sessionId":"missing"}}
                ]
            });
            let first = runtime.run_tool("workflow.run", &plan);
            assert_eq!(first["evidence"]["failedStepIndex"], 1, "{first:?}");
            let retry = runtime.run_tool("workflow.run", &plan);
            if cached {
                assert_eq!(retry["evidence"]["failedStepIndex"], 1);
            } else {
                assert_eq!(first["evidence"]["idempotencyKeyConsumed"], true);
                assert_eq!(retry["evidence"]["degradedReason"], "prior_workflow_side_effect");
                assert_eq!(retry["evidence"]["stepsRun"], 0);
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn window_receipts_survive_native_drain_failure_on_bounded_event_pages() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let native = uia_events::NativeSubscription::test_only_lease();
        native.test_only_poison_event_queue();
        let mut observed = session();
        observed.native_uia = Some(native);
        observed.push_event(json!({"type":"window_opened", "title":"dropped"}).as_object().unwrap().clone());
        observed.push_event(json!({
            "type":"uia_property_changed", "eventSource":"uia-native", "property":"enabled", "verified":false,
        }).as_object().unwrap().clone());
        for event in diff_window_summaries(
            &[win("one", "Before", false, 10)], &[win("one", "After", true, 30)],
            true, true, Some("previous"), Some("one"), 12345,
        ) {
            observed.push_event(event);
        }
        observed.events.remove(0);
        observed.dropped_events = 1;
        store_native_session(&runtime, observed);
        for (cursor, limit, expected_sequences) in [
            (0, 1, vec![]), (0, 3, vec![2, 3]), (4, 2, vec![4, 5]), (9999, 2, vec![]),
        ] {
            let failed = runtime.run_tool("observe.events", &json!({
                "sessionId":"test", "refresh":true, "cursor":cursor, "limit":limit,
            }));
            let summary = crate::result::apply_evidence_level(failed, Some("summary"), None);
            assert_eq!(summary["ok"], false);
            let evidence = &summary["evidence"];
            assert_eq!(evidence["windowRefreshApplied"], true);
            assert_eq!(evidence["nativeEventBufferDrained"], false);
            assert_eq!(evidence["nativeUiaEvents"]["eventBufferAvailable"], false);
            assert_eq!(evidence["verified"], false);
            let retained = runtime.live_session("test").unwrap();
            let effective_cursor = cursor.max(retained.dropped_events).min(retained.cursor);
            let next_cursor = effective_cursor.saturating_add(limit).min(retained.cursor);
            assert_eq!(evidence["cursor"], effective_cursor);
            assert_eq!(evidence["nextCursor"], next_cursor);
            assert_eq!(evidence["droppedEvents"], 1);
            let recovered = runtime.run_tool("observe.events", &json!({
                "sessionId":"test", "cachedOnly":true, "cursor":cursor, "limit":limit,
            }));
            assert_eq!(recovered["ok"], true);
            assert_eq!(recovered["data"]["cachedOnly"], true);
            assert_eq!(recovered["evidence"]["nativeEventBufferDrained"], false);
            assert_eq!(recovered["data"]["nextCursor"], next_cursor);
            assert_eq!(recovered["data"]["events"], json!(&retained.events[
                effective_cursor - retained.dropped_events..next_cursor - retained.dropped_events
            ]));
            if (effective_cursor..next_cursor).contains(&1) {
                let cached = &evidence["nativeUiaReceipts"]["1"];
                assert_eq!(cached["property"], "enabled");
                assert_eq!(cached["verified"], false);
            } else {
                assert!(evidence.get("nativeUiaReceipts").is_none());
            }
            let receipts = evidence.get("windowReceipts").and_then(Value::as_object);
            if expected_sequences.is_empty() {
                assert!(receipts.is_none());
            } else {
                let receipts = receipts.unwrap();
                assert_eq!(receipts.len(), expected_sequences.len());
                for seq in expected_sequences {
                    let receipt = &receipts[&seq.to_string()];
                    assert_eq!(receipt["seq"], seq);
                    assert_eq!(receipt["verified"], false);
                    let original = retained.events.iter().find(|event| event["seq"] == seq).unwrap();
                    assert_eq!(receipt, &Value::Object(original.clone()));
                }
            }
        }
        runtime.update_session("test", |live| {
            live.active_window_hash = Some("controlled-previous-foreground".to_string());
        }).unwrap();
        let failed = runtime.run_tool("observe.snapshot", &json!({"sessionId":"test", "refresh":true}));
        let summary = crate::result::apply_evidence_level(failed, Some("summary"), None);
        assert_eq!(summary["ok"], false);
        assert_eq!(summary["evidence"]["windowRefreshApplied"], true);
        assert_eq!(summary["evidence"]["nativeEventBufferDrained"], false);
        assert!(summary["evidence"]["windowReceipts"].as_object().unwrap().values()
            .any(|event| event["previousWindowHandleHash"] == "controlled-previous-foreground"
                && event["verified"] == false));
    }

    #[cfg(windows)]
    #[test]
    fn frame_receipts_survive_native_drain_failure_on_bounded_event_pages() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let control = Runtime::new(crate::types::RuntimeEnv::new());
        let native = uia_events::NativeSubscription::test_only_lease();
        native.test_only_poison_event_queue();
        let native_failure = native.drain().unwrap_err();
        let mut observed = session();
        for event in [
            json!({"type":"frame_capture_failed", "error":{"message":"dropped"}}),
            json!({"type":"window_opened", "title":"Unrelated", "verified":false}),
            json!({
                "type":"frame_capture_failed", "timestampMs":12345, "windowHandleHash":"one",
                "error":{"code":"provider_unavailable", "message":"Prior capture failed"},
                "captureRoute":"wgc", "captureAttempted":true, "captureProduced":false,
                "minimizedWakeApplied":true, "foregroundPreserved":true, "cursorPreserved":false,
                "backgroundSafe":false, "dispatched":false, "verified":false,
                "visualChangeObserved":null, "wgcCleanupFailed":true,
                "wgcCleanup":{"apiAcknowledged":false, "resourceReleaseVerified":false,
                    "errors":[{"resource":"GraphicsCaptureSession.Close", "hresult":"0x80004005"}]},
            }),
            json!({"type":"uia_property_changed", "verified":false}),
            json!({"type":"frame_observation_discarded", "baselineUnchanged":true,
                "discardedReason":"newer_frame_observation_already_applied",
                "dispatched":false, "verified":false, "visualChangeObserved":null}),
        ] {
            observed.push_event(event.as_object().unwrap().clone());
        }
        observed.events.remove(0);
        observed.dropped_events = 1;
        let retained_events = observed.events.clone();
        control.store_session(observed.clone()).unwrap();
        observed.native_uia = Some(native);
        store_native_session(&runtime, observed);
        for level in ["summary", "standard"] {
            for (cursor, limit, expected_sequences) in [
                (0_usize, 1, vec![]), (0, 2, vec![2]), (2, 1, vec![2]),
                (3, 1, vec![]), (3, 2, vec![4]), (4, 1, vec![4]), (9999, 2, vec![]),
            ] {
                let args = json!({"sessionId":"test", "refresh":false, "cursor":cursor, "limit":limit});
                let failed = crate::result::apply_evidence_level(
                    runtime.run_tool("observe.events", &args), Some(level), None,
                );
                let successful = crate::result::apply_evidence_level(
                    control.run_tool("observe.events", &args), Some(level), None,
                );
                assert_eq!(failed["ok"], false);
                assert_eq!(successful["ok"], true);
                assert_eq!(failed["error"]["code"], json!(native_failure.code));
                assert_eq!(failed["error"]["message"], json!(native_failure.message));
                let evidence = &failed["evidence"];
                assert_eq!(evidence["nativeUiaEvents"]["eventBufferAvailable"], false);
                assert_eq!(evidence["route"], "uia-native-events");
                for field in ["windowRefreshApplied", "nativeEventBufferDrained", "dispatched", "verified"] {
                    assert_eq!(evidence[field], false, "{level}/{cursor}/{field}");
                }
                let current = cursor.clamp(1, 5);
                let next = (current + limit).min(5);
                assert_eq!(evidence["cursor"], current);
                assert_eq!(evidence["nextCursor"], next);
                assert_eq!(evidence["totalEvents"], 5);
                assert_eq!(evidence["droppedEvents"], 1);
                let receipts = evidence.get("frameReceipts").and_then(Value::as_object);
                if expected_sequences.is_empty() {
                    assert!(receipts.is_none(), "{level}/{cursor}");
                } else {
                    let receipts = receipts.unwrap_or_else(|| panic!("{level}/{cursor}: historical frame receipts missing"));
                    assert_eq!(receipts.len(), expected_sequences.len());
                    for seq in expected_sequences {
                        assert!((current..next).contains(&seq));
                        let receipt = &receipts[&seq.to_string()];
                        assert_eq!(receipt["dispatched"], false);
                        assert_eq!(receipt["verified"], false);
                    }
                }
                assert_eq!(evidence.get("frameReceipts"), successful["evidence"].get("frameReceipts"));
                assert_eq!(evidence.get("windowReceipts"), successful["evidence"].get("windowReceipts"));
                if let Some(receipt) = evidence.get("frameReceipts").and_then(|receipts| receipts.get("2")) {
                    assert_eq!(receipt["error"]["message"], "Prior capture failed");
                    assert_eq!(receipt["captureAttempted"], true);
                    assert_eq!(receipt["captureProduced"], false);
                    assert_eq!(receipt["minimizedWakeApplied"], true);
                    assert_eq!(receipt["cursorPreserved"], false);
                    assert_eq!(receipt["backgroundSafe"], false);
                    assert_eq!(receipt["visualChangeObserved"], Value::Null);
                    assert_eq!(receipt["wgcCleanupFailed"], true);
                    if level == "summary" {
                        assert_eq!(receipt["wgcCleanup"]["errorsCount"], 1);
                    } else {
                        assert_eq!(receipt["wgcCleanup"]["errors"][0]["resource"], "GraphicsCaptureSession.Close");
                        assert_eq!(receipt["wgcCleanup"]["errors"][0]["hresult"], "0x80004005");
                    }
                }
                if let Some(receipt) = evidence.get("frameReceipts").and_then(|receipts| receipts.get("4")) {
                    assert_eq!(receipt["baselineUnchanged"], true);
                    assert_eq!(receipt["discardedReason"], "newer_frame_observation_already_applied");
                }
            }
        }
        assert_eq!(runtime.live_session("test").unwrap().events, retained_events);
    }

    #[test]
    fn event_pagination_summarizes_only_retained_frame_events_on_the_requested_page() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let mut observed = session();
        for event in [
            json!({ "type": "frame_capture_failed" }),
            json!({ "type": "window_opened", "title": "unrelated" }),
            json!({
                "type": "frame_baseline_established", "baselineReset": true,
                "previousCaptureRoute": "wgc", "captureRoute": "print_window",
                "baselineResetReason": "capture_route_changed", "minimizedWakeApplied": true,
                "foregroundPreserved": true, "cursorPreserved": false, "backgroundSafe": false,
                "wgcCleanupFailed": true, "verified": false, "visualChangeObserved": null,
                "wgcCleanup": {"apiAcknowledged":false, "resourceReleaseVerified":false,
                    "errors":[{"resource":"GraphicsCaptureSession.Close", "hresult":"0x80004005"}]},
            }),
            json!({ "type": "frame_changed", "visualChangeObserved": true, "verified": false }),
            json!({
                "type": "frame_observation_discarded", "baselineUnchanged": true,
                "discardedReason": "newer_frame_observation_already_applied",
            }),
        ] {
            observed.push_event(event.as_object().unwrap().clone());
        }
        observed.events.remove(0);
        observed.dropped_events = 1;
        runtime.store_session(observed).unwrap();
        let read = |cursor, limit| {
            runtime.run_tool("observe.events", &json!({
                "sessionId": "test", "cursor": cursor, "limit": limit,
            }))
        };
        let page = |cursor, limit| crate::result::apply_evidence_level(read(cursor, limit), Some("summary"), None);
        let mut raw = read(0, 2);
        // Model a later read with session observations opposite to those at frame capture.
        raw.get_mut("evidence").unwrap()["foregroundPreserved"] = json!(false);
        raw.get_mut("evidence").unwrap()["cursorPreserved"] = json!(true);
        let standard = crate::result::apply_evidence_level(raw.clone(), Some("standard"), None);
        let error = &standard["evidence"]["frameReceipts"]["2"]["wgcCleanup"]["errors"][0];
        assert_eq!(error["resource"], "GraphicsCaptureSession.Close");
        assert_eq!(error["hresult"], "0x80004005");
        let first = crate::result::apply_evidence_level(raw, Some("summary"), None);
        assert_eq!(first["evidence"]["foregroundPreserved"], false);
        assert_eq!(first["evidence"]["cursorPreserved"], true);
        assert_eq!(first["summary"]["cursor"], 1);
        assert_eq!(first["summary"]["nextCursor"], 3);
        let receipts = first["evidence"]["frameReceipts"].as_object().unwrap();
        assert_eq!(receipts.len(), 1);
        let baseline = &receipts["2"];
        assert_eq!(baseline["baselineResetReason"], "capture_route_changed");
        assert_eq!(baseline["previousCaptureRoute"], "wgc");
        assert_eq!(baseline["captureRoute"], "print_window");
        assert_eq!(baseline["minimizedWakeApplied"], true);
        assert_eq!(baseline["wgcCleanupFailed"], true);
        assert_eq!(baseline["wgcCleanup"]["apiAcknowledged"], false);
        assert_eq!(baseline["wgcCleanup"]["resourceReleaseVerified"], false);
        assert_eq!(baseline["wgcCleanup"]["errorsCount"], 1);
        assert_eq!(baseline["foregroundPreserved"], true);
        assert_eq!(baseline["cursorPreserved"], false);
        assert_eq!(baseline["backgroundSafe"], false);
        assert_eq!(baseline.get("visualChangeObserved"), Some(&Value::Null));
        let second = page(3, 2);
        let evidence = &second["evidence"];
        assert_eq!(evidence["frameReceipts"].as_object().unwrap().len(), 2);
        assert_eq!(evidence["frameReceipts"]["3"]["visualChangeObserved"], true);
        assert_eq!(evidence["frameReceipts"]["3"]["verified"], false);
        assert_eq!(evidence["frameReceipts"]["4"]["baselineUnchanged"], true);
        assert_eq!(evidence["frameReceipts"]["4"]["discardedReason"], "newer_frame_observation_already_applied");
        assert_eq!(evidence["dispatched"], false);
        assert_eq!(evidence["verified"], false);
        assert!(!evidence.as_object().unwrap().contains_key("visualChangeObserved"));
        for cursor in [1, 5] {
            assert!(page(cursor, 1)["evidence"].get("frameReceipts").is_none());
        }
    }

    #[test]
    fn event_pagination_index_conversion_preserves_exact_integer_bounds() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.events").unwrap();
        for value in [json!(0), json!(0.0), json!(1), json!(1.0), json!(usize::MAX)] {
            let args = json!({ "cursor": value });
            let parsed = runtime.events_integer_argument(
                &tool, now_ms(), args.as_object().unwrap(), "cursor", 0, 0..=usize::MAX,
            ).unwrap();
            let expected = if value == json!(usize::MAX) { usize::MAX } else { value.as_f64().unwrap() as usize };
            assert_eq!(parsed, expected);
        }
        let args = json!({ "cursor": 2_f64.powi(usize::BITS as i32) });
        let failure = runtime.events_integer_argument(
            &tool, now_ms(), args.as_object().unwrap(), "cursor", 0, 0..=usize::MAX,
        ).unwrap_err();
        assert_eq!(failure["error"]["code"], json!("validation_failed"));
        assert_eq!(failure["evidence"]["inputPath"], json!("$.cursor"));
        assert_eq!(failure["evidence"]["nativeEventBufferDrained"], json!(false));
    }

    #[test]
    fn event_pagination_invalid_refresh_preserves_cached_session() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let mut observed = session();
        observed.push_event(json!({ "type": "synthetic" }).as_object().cloned().unwrap());
        runtime.store_session(observed).unwrap();
        let result = runtime.run_tool("observe.events", &json!({
            "sessionId": "test", "cursor": 0.5, "limit": 1.5, "refresh": true,
        }));
        assert_eq!(result["error"]["code"], json!("validation_failed"));
        assert_eq!(result["evidence"]["inputPath"], json!("$.cursor"));
        for key in ["windowRefreshApplied", "nativeEventBufferDrained", "captureAttempted", "verified"] {
            assert_eq!(result["evidence"][key], json!(false));
        }
        let retained = runtime.live_session("test").unwrap();
        assert_eq!((retained.cursor, retained.dropped_events, retained.events.len()), (1, 0, 1));
        assert!(retained.window_summary.is_empty());
        assert!(retained.last_window_observed_at.is_none());
    }

    fn frame_observation(window: &str, hash: &str) -> FrameObservation {
        frame_on_route(window, hash, "test-frame")
    }

    fn frame_on_route(window: &str, hash: &str, route: &'static str) -> FrameObservation {
        FrameObservation {
            composed_100ns: None,
            window_hash: window.to_string(),
            #[cfg(windows)]
            identity: Some((windows::Win32::Foundation::HWND::default(), window::TargetIdentity { thread: 7, process: 11 }).into()),
            observed_at: Instant::now(),
            evidence: json!({
                "verified": false, "windowHandleHash": window, "frameHash": hash,
                "captureReliable": true, "captureRoute": route,
            }).as_object().unwrap().clone(),
            outcome: Ok((route, hash.to_string())),
        }
    }

    #[test]
    fn incremental_frame_missing_session_rejects_reads_without_attempting_a_wake() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        store_then_expire(&runtime, session());
        for (tool, args) in [
            ("observe.snapshot", json!({
                "sessionId": "test", "includeFrameDiff": true, "windowHandleHash": "nonexistent-frame-target",
                "minimizedStrategy": "background_wake",
            })),
            ("observe.snapshot", json!({"sessionId": "test"})),
            ("observe.events", json!({"sessionId": "test", "refresh": true})),
            ("observe.events", json!({"sessionId": "test"})),
        ] {
            let result = runtime.run_tool(tool, &args);
            let summary = crate::result::apply_evidence_level(result, Some("summary"), None);
            assert_eq!(summary["error"]["code"], "target_not_found");
            let evidence = &summary["evidence"];
            assert_eq!(evidence["degradedReason"], "observation_session_unavailable");
            assert_eq!(evidence["captureRoute"], "none");
            assert!(evidence.get("frameObservation").is_none());
            assert_eq!(evidence.get("visualChangeObserved"), Some(&Value::Null));
            for key in ["captureAttempted", "minimizedWakeAttempted", "minimizedWakeApplied",
                "windowRefreshApplied", "nativeEventBufferDrained", "dispatched", "verified"] {
                assert_eq!(evidence[key], false, "{tool}/{key}");
            }
        }
        assert!(runtime.state.read().unwrap().sessions.is_empty());
    }

    #[test]
    fn incremental_frame_rechecks_session_after_enumeration_before_capture() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for expired in [true, false] {
            runtime.store_session(session()).unwrap();
            let previous = runtime.live_session("test").unwrap();
            if expired {
                runtime.update_session("test", |s| s.expires_at = now_ms()).unwrap();
            } else {
                runtime.delete_session("test").unwrap();
            }
            let frame = runtime.capture_if_session_live(&previous.id, || panic!("capture after session loss"));
            assert!(frame.is_none());
            assert!(runtime.state.read().unwrap().sessions.is_empty());
        }
        runtime.store_session(session()).unwrap();
        let frame = runtime.capture_if_session_live("test", || {
            assert!(runtime.state.try_write().is_ok(), "runtime locked during capture");
            frame_on_route("target", "hash", "wgc-d3d11")
        });
        assert_eq!(frame.unwrap().window_hash, "target");
    }

    #[test]
    fn incremental_frame_session_loss_after_capture_keeps_wake_without_claiming_comparison() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.snapshot").unwrap();
        let mut frame = frame_on_route("target", "hash", "wgc-d3d11");
        frame.evidence.insert("minimizedWakeApplied".to_string(), json!(true));
        frame.evidence.insert("captureProduced".to_string(), json!(true));
        frame.evidence.insert("cursorPreserved".to_string(), json!(false));
        let result = runtime.missing_observation_read(&tool, now_ms(), Some(frame));
        let evidence = &result["evidence"];
        assert!(evidence.get("minimizedWakeApplied").is_none());
        assert_eq!(evidence["windowRefreshApplied"], false);
        let sample = &evidence["frameObservation"];
        assert_eq!(sample["captureProduced"], true);
        assert_eq!(sample["minimizedWakeApplied"], true);
        assert_eq!(sample["cursorPreserved"], false);
        assert_eq!(sample["observationStatus"], "session_unavailable");
        assert_eq!(sample["observationCompleted"], false);
        assert_eq!(sample.get("visualChangeObserved"), Some(&Value::Null));
    }

    #[test]
    fn incremental_frame_report_survives_native_event_failure_and_summary() {
        let outer = window::SessionObservation { foreground_preserved: Some(true), cursor_preserved: Some(true) };
        for safe in [Some(false), None, Some(true)] {
            let mut native = json!({"route":"uia-native-events", "nativeUiaEvents":{"registered":false}})
                .as_object().unwrap().clone();
            let mut frame = json!({
                "route":"wgc", "visualChangeObserved":true, "verified":false,
                "foregroundPreserved":safe, "cursorPreserved":true, "minimizedWakeApplied":true
            }).as_object().unwrap().clone();
            if let Some(safe) = safe {
                frame.insert("backgroundSafe".to_string(), json!(safe));
            }
            retain_snapshot_frame(&mut native, frame.clone());
            attach_snapshot_session(&mut native, outer);
            let summary = crate::result::summarize_evidence(Some(&Value::Object(native)));
            assert_eq!(summary["frameObservation"], Value::Object(frame));
            assert_eq!(summary["route"], "uia-native-events");
            assert_eq!(summary["nativeUiaEvents"]["registered"], false);
            assert_eq!(summary["foregroundPreserved"], true);
            assert_eq!(summary["backgroundSafe"], safe == Some(true));
            assert_eq!(summary["verified"], false);
            assert_eq!(summary["dispatched"], false);
        }
    }

    #[test]
    fn incremental_frame_baselines_are_per_window_and_reset_after_failures() {
        let mut session = session();
        let (first, event) = apply_frame_observation(&mut session, &frame_observation("a", "one"));
        assert_eq!(first["observationStatus"], json!("baseline_established"));
        assert_eq!(first["visualChangeObserved"], Value::Null);
        assert_eq!(event.unwrap()["type"], json!("frame_baseline_established"));

        let (same, event) = apply_frame_observation(&mut session, &frame_observation("a", "one"));
        assert_eq!(same["visualChangeObserved"], json!(false));
        assert!(event.is_none());

        let (changed, event) = apply_frame_observation(&mut session, &frame_observation("a", "two"));
        assert_eq!(changed["visualChangeObserved"], json!(true));
        assert_eq!(event.unwrap()["verified"], json!(false));

        let (switched, _) = apply_frame_observation(&mut session, &frame_observation("b", "three"));
        assert_eq!(switched["observationStatus"], json!("baseline_established"));
        assert_eq!(switched["visualChangeObserved"], Value::Null);

        let mut failed = frame_observation("b", "unused");
        failed.outcome = Err(crate::providers::ProviderError::unavailable("No reliable frame."));
        let (report, event) = apply_frame_observation(&mut session, &failed);
        assert_eq!(report["observationCompleted"], json!(false));
        assert_eq!(report["baselineReset"], json!(true));
        assert_eq!(report["visualChangeObserved"], Value::Null);
        assert_eq!(event.unwrap()["type"], json!("frame_capture_failed"));
        assert!(session.last_frame_hash.is_none());
        assert!(session.last_frame_window_hash.is_none());
        assert!(session.last_frame_route.is_none());

        let (recovered, _) = apply_frame_observation(&mut session, &frame_observation("b", "four"));
        assert_eq!(recovered["observationStatus"], json!("baseline_established"));
        assert_eq!(session.screenshots_started, 6);
    }

    #[test]
    fn failed_other_window_keeps_baseline_for_next_same_window_comparison() {
        let mut session = session();
        let mut first = frame_on_route("a", "one", "wgc-d3d11");
        first.composed_100ns = Some(100);
        #[cfg(windows)]
        let baseline_identity = first.identity;
        apply_frame_observation(&mut session, &first);

        let mut missing = frame_on_route("b", "unused", "wgc-d3d11");
        missing.observed_at = first.observed_at + Duration::from_millis(1);
        missing.composed_100ns = None;
        missing.evidence.insert("captureAttempted".to_string(), json!(false));
        missing.outcome = Err(crate::providers::ProviderError::unavailable("Target B was not found."));
        let (failed, event) = apply_frame_observation(&mut session, &missing);
        assert_eq!(failed["observationStatus"], json!("unavailable"));
        assert_eq!(failed["baselineReset"], json!(false));
        assert_eq!(failed["visualChangeObserved"], Value::Null);
        assert_eq!(event.unwrap()["type"], json!("frame_capture_failed"));
        assert_eq!(session.last_frame_hash.as_deref(), Some("one"));
        assert_eq!(session.last_frame_window_hash.as_deref(), Some("a"));
        assert_eq!(session.last_frame_route, Some("wgc-d3d11"));
        assert_eq!(session.last_frame_composed_100ns, Some(100));
        assert_eq!(session.last_frame_observed_at, Some(missing.observed_at));
        #[cfg(windows)]
        assert_eq!(session.last_frame_identity, baseline_identity);
        assert_eq!(session.capture_attempts, 0);

        let mut delayed = frame_on_route("A", "late", "wgc-d3d11");
        delayed.observed_at = first.observed_at + Duration::from_micros(500);
        delayed.composed_100ns = Some(150);
        let (stale, event) = apply_frame_observation(&mut session, &delayed);
        assert_eq!(stale["observationStatus"], json!("stale_observation"));
        assert_eq!(stale["baselineUnchanged"], json!(true));
        assert_eq!(stale["visualChangeObserved"], Value::Null);
        assert_eq!(event.unwrap()["type"], json!("frame_observation_discarded"));
        assert_eq!(session.last_frame_hash.as_deref(), Some("one"));
        assert_eq!(session.last_frame_composed_100ns, Some(100));
        assert_eq!(session.last_frame_observed_at, Some(missing.observed_at));

        let mut next = frame_on_route("A", "two", "wgc-d3d11");
        next.observed_at = missing.observed_at + Duration::from_millis(1);
        next.composed_100ns = Some(200);
        let (changed, event) = apply_frame_observation(&mut session, &next);
        assert_eq!(changed["observationStatus"], json!("change_observed"));
        assert_eq!(changed["visualChangeObserved"], json!(true));
        assert_eq!(event.unwrap()["type"], json!("frame_changed"));
        assert_eq!(session.last_frame_hash.as_deref(), Some("two"));
    }

    #[test]
    #[cfg(windows)]
    fn incremental_frame_identity_is_checked_at_capture_and_commit() {
        let mut session = session();
        let first = frame_observation("a", "one");
        apply_frame_observation(&mut session, &first);
        assert_eq!(frame_identity_for(&session, "A"), first.identity);
        assert!(frame_identity_for(&session, "b").is_none());
        let (same, event) = apply_frame_observation(&mut session, &frame_observation("A", "one"));
        assert_eq!(same["visualChangeObserved"], false);
        assert!(event.is_none());

        // Two independently validated captures were prepared against an empty session.
        let mut concurrent = frame_observation("a", "two");
        concurrent.identity = Some((windows::Win32::Foundation::HWND::default(),
            window::TargetIdentity { thread: 7, process: 12 }).into());
        let (report, event) = apply_frame_observation(&mut session, &concurrent);
        assert_eq!(report["baselineResetReason"], "visual_target_identity_changed");
        assert_eq!(report["visualChangeObserved"], Value::Null);
        assert_eq!(event.unwrap()["type"], "frame_baseline_established");
        assert_eq!(frame_identity_for(&session, "a"), concurrent.identity);

        let mut failed = concurrent;
        failed.outcome = Err(crate::providers::ProviderError::unavailable("Lost target"));
        let (report, _) = apply_frame_observation(&mut session, &failed);
        assert_eq!(report["baselineReset"], true);
        assert!(session.last_frame_identity.is_none());
    }

    #[test]
    #[cfg(windows)]
    fn late_failed_frame_with_another_identity_preserves_current_baseline_and_order() {
        for bound in [true, false] {
            for attempted in [true, false] {
                let mut session = session();
                let mut failed = frame_on_route("A", "unused", "wgc-d3d11");
                if !bound {
                    failed.identity = None;
                }
                let mut current = frame_on_route("a", "new", "wgc-d3d11");
                current.identity = Some((windows::Win32::Foundation::HWND::default(),
                    window::TargetIdentity { thread: 7, process: 12 }).into());
                current.composed_100ns = Some(200);
                apply_frame_observation(&mut session, &current);
                failed.observed_at = current.observed_at + Duration::from_millis(2);
                let error = crate::providers::ProviderError::new(
                    "target_not_found", "Frame target identity could not be confirmed.",
                    json!({
                        "observationStatus": "unavailable", "observationCompleted": false,
                        "captureAttempted": attempted, "captureReliable": false,
                        "foregroundPreserved": true, "cursorPreserved": false, "backgroundSafe": false,
                        "visualTargetIdentityMatched": false, "dispatched": false, "verified": false,
                    }).as_object().unwrap().clone(),
                );
                failed.evidence = error.payload.clone();
                failed.evidence.insert("error".into(), json!({"code": error.code, "message": error.message}));
                failed.outcome = Err(error);
                let (report, event) = apply_frame_observation(&mut session, &failed);
                let mut event = event.unwrap();
                assert_eq!(event["type"], "frame_observation_discarded");
                event.insert("seq".into(), json!(1));
                let (_, receipt) = frame_event_receipt(&event).unwrap();
                let tool = crate::catalog::tool_by_name("observe.snapshot").unwrap();
                let result = finish_snapshot(
                    &tool, now_ms(), JsonObject::new(), JsonObject::new(), Some(report), failed.outcome.err(),
                );
                assert_eq!(result["ok"], false);
                assert_eq!(result["error"]["code"], "target_not_found");
                let summary = crate::result::summarize_evidence(result.get("evidence"));
                for view in [&result["data"], &result["evidence"], &result["data"]["frameObservation"],
                    &summary["frameObservation"], &receipt] {
                    assert_eq!(view["observationStatus"], "stale_observation");
                    assert_eq!(view["discardedReason"], "frame_identity_does_not_match_baseline");
                    assert_eq!(view["baselineUnchanged"], true);
                    assert_eq!(view["captureAttempted"], attempted);
                    assert_eq!(view["cursorPreserved"], false);
                    assert_eq!(view["backgroundSafe"], false);
                    assert_eq!(view["visualChangeObserved"], Value::Null);
                    assert_eq!(view["verified"], false);
                }
                assert_eq!(session.last_frame_window_hash.as_deref(), Some("a"));
                assert_eq!(session.last_frame_hash.as_deref(), Some("new"));
                assert_eq!(session.last_frame_identity, current.identity);
                assert_eq!(session.last_frame_route, Some("wgc-d3d11"));
                assert_eq!(session.last_frame_composed_100ns, Some(200));
                assert_eq!(session.last_frame_observed_at, Some(current.observed_at));
                assert_eq!(session.screenshots_started, 2);
                assert_eq!(session.capture_attempts, u64::from(attempted));

                current.observed_at += Duration::from_millis(1);
                current.composed_100ns = Some(300);
                current.outcome = Ok(("wgc-d3d11", "changed".to_string()));
                let (next, event) = apply_frame_observation(&mut session, &current);
                assert_eq!(next["observationStatus"], "change_observed");
                assert_eq!(next["visualChangeObserved"], true);
                assert_eq!(event.unwrap()["type"], "frame_changed");
            }
        }
    }

    #[test]
    fn incremental_frame_route_switch_restarts_comparison_even_with_identical_hashes() {
        let mut session = session();
        let old = frame_on_route("a", "old", "wgc-d3d11");
        apply_frame_observation(&mut session, &old);
        for (previous, current, hash) in [
            ("wgc-d3d11", "print-window", "different"),
            ("print-window", "wgc-d3d11", "same"),
        ] {
            let (report, event) = apply_frame_observation(&mut session, &frame_on_route("a", hash, current));
            let event = event.unwrap();
            assert_eq!(event["type"], json!("frame_baseline_established"));
            let mut evidence = JsonObject::new();
            copy_observation_evidence(&report, &mut evidence);
            for view in [&report, &event, &evidence] {
                assert_eq!(view["baselineReset"], json!(true));
                assert_eq!(view["baselineResetReason"], json!("capture_route_changed"));
                assert_eq!(view["previousCaptureRoute"], json!(previous));
                assert_eq!(view["captureRoute"], json!(current));
                assert_eq!(view["visualChangeObserved"], Value::Null);
                assert_eq!(view["verified"], json!(false));
            }
            let (same, event) = apply_frame_observation(&mut session, &frame_on_route("a", hash, current));
            assert!(event.is_none());
            assert_eq!(same["visualChangeObserved"], json!(false));
            let (next, _) = apply_frame_observation(&mut session, &frame_on_route("a", "same", current));
            assert_eq!(next["visualChangeObserved"], json!(hash != "same"));
        }
    }

    #[test]
    fn frame_budget_separates_requests_attempts_and_unknowns_even_for_late_failures() {
        let mut session = session();
        let mut late = frame_observation("a", "old");
        late.outcome = Err(crate::providers::ProviderError::unavailable("Readback failed"));
        late.evidence.insert("captureAttempted".into(), json!(true));
        late.evidence.insert("captureProduced".into(), json!(false));
        let mut current = frame_on_route("a", "new", "print-window");
        current.observed_at = late.observed_at + Duration::from_millis(1);
        current.evidence.insert("captureAttempted".into(), json!(true));
        current.evidence.insert("printWindowFallbackAttempted".into(), json!(true));
        apply_frame_observation(&mut session, &current);
        for attempted in [json!(true), json!(false), Value::Null] {
            late.evidence.insert("captureAttempted".into(), attempted);
            let (report, _) = apply_frame_observation(&mut session, &late);
            assert_eq!(report["observationStatus"], "stale_observation");
        }
        late.evidence.remove("captureAttempted");
        apply_frame_observation(&mut session, &late);
        assert_eq!(session.screenshots_started, 5);
        assert_eq!(session.capture_attempts, 2);
        assert_eq!(session.capture_attempts_unknown, 2);
        assert_eq!(session.last_frame_hash.as_deref(), Some("new"));
    }

    #[test]
    fn incremental_frame_rejects_older_wgc_composition_even_when_readback_finishes_later() {
        let mut session = session();
        let mut current = frame_on_route("a", "new", "wgc-d3d11");
        current.composed_100ns = Some(200);
        apply_frame_observation(&mut session, &current);
        let mut older = frame_on_route("A", "old", "wgc-d3d11");
        older.observed_at = current.observed_at + Duration::from_millis(2);
        older.composed_100ns = Some(100);
        older.evidence.extend(json!({
            "captureAttempted": true, "foregroundPreserved": true, "cursorPreserved": false,
            "wgcFrameTiming": {"withinCaptureInterval": true, "applicationRedrawVerified": false},
        }).as_object().unwrap().clone());
        let (report, event) = apply_frame_observation(&mut session, &older);
        let mut event = event.unwrap();
        assert_eq!(event["type"], "frame_observation_discarded");
        event.insert("seq".into(), json!(1));
        let (_, receipt) = frame_event_receipt(&event).unwrap();
        for evidence in [json!(report), receipt] {
            assert_eq!(evidence["discardedReason"], "older_wgc_composition");
            assert_eq!(evidence["baselineUnchanged"], true);
            assert_eq!(evidence["wgcFrameTiming"], older.evidence["wgcFrameTiming"]);
            assert_eq!(evidence["foregroundPreserved"], true);
            assert_eq!(evidence["cursorPreserved"], false);
            assert_eq!(evidence["visualChangeObserved"], Value::Null);
            assert_eq!(evidence["verified"], false);
        }
        assert_eq!(session.capture_attempts, 1);
        assert_eq!(session.last_frame_observed_at, Some(current.observed_at));
        assert_eq!(session.last_frame_composed_100ns, Some(200));
        assert_eq!(session.last_frame_hash.as_deref(), Some("new"));
        current.observed_at += Duration::from_millis(1);
        current.composed_100ns = Some(300);
        let (next, event) = apply_frame_observation(&mut session, &current);
        assert_eq!(next["visualChangeObserved"], false);
        assert!(event.is_none());
    }

    #[test]
    fn incremental_frame_keeps_order_across_an_untimed_pixel_change() {
        let mut session = session();
        let mut first = frame_on_route("a", "original", "wgc-d3d11");
        first.composed_100ns = Some(200);
        apply_frame_observation(&mut session, &first);
        let mut changed = frame_on_route("a", "changed", "wgc-d3d11");
        let (report, _) = apply_frame_observation(&mut session, &changed);
        assert_eq!(report["visualChangeObserved"], true);
        let mut older = frame_on_route("a", "original", "wgc-d3d11");
        older.composed_100ns = Some(100);
        let (report, event) = apply_frame_observation(&mut session, &older);
        assert_eq!(report["discardedReason"], "older_wgc_composition");
        assert_eq!(report["visualChangeObserved"], Value::Null);
        assert_eq!(event.unwrap()["type"], "frame_observation_discarded");
        changed.observed_at = Instant::now();
        changed.composed_100ns = Some(201);
        let (report, _) = apply_frame_observation(&mut session, &changed);
        assert_eq!(report["visualChangeObserved"], false);
    }

    #[test]
    fn incremental_frame_keeps_wgc_order_across_fallback() {
        let mut session = session();
        for (route, stamp, hash, expected) in [
            ("wgc-d3d11", Some(200), "original", "baseline_established"),
            ("print-window", None, "fallback", "baseline_established"),
            ("wgc-d3d11", Some(100), "late", "stale_observation"),
            ("print-window", None, "fallback", "no_change_observed"),
            ("wgc-d3d11", None, "untimed", "baseline_established"),
            ("wgc-d3d11", Some(199), "late", "stale_observation"),
            ("wgc-d3d11", Some(201), "untimed", "no_change_observed"),
        ] {
            let mut sample = frame_on_route("a", hash, route);
            sample.composed_100ns = stamp;
            let (report, event) = apply_frame_observation(&mut session, &sample);
            assert_eq!(report["observationStatus"], expected, "{report:?}");
            if expected == "stale_observation" {
                assert_eq!(event.unwrap()["type"], "frame_observation_discarded");
                assert_eq!(report["discardedReason"], "older_wgc_composition");
                assert_eq!(report["baselineUnchanged"], true);
                assert_eq!(report["visualChangeObserved"], Value::Null);
                assert_eq!(report["verified"], false);
                assert!(!report.contains_key("baselineReset"));
            }
        }
        #[cfg(windows)]
        {
            let mut replacement = frame_on_route("a", "new-process", "wgc-d3d11");
            replacement.identity = Some((windows::Win32::Foundation::HWND::default(),
                window::TargetIdentity { thread: 7, process: 12 }).into());
            replacement.composed_100ns = Some(1);
            let (report, _) = apply_frame_observation(&mut session, &replacement);
            assert_eq!(report["baselineResetReason"], "visual_target_identity_changed");
            assert_eq!(report["observationStatus"], "baseline_established");
        }
    }

    #[test]
    fn incremental_frame_wgc_order_is_local_to_the_target_until_reset() {
        for (window, route, stamp, status, bound) in [
            ("b", "wgc-d3d11", Some(1), "baseline_established", Some(1)),
            ("b", "wgc-d3d11", None, "baseline_established", None),
            ("a", "print-window", None, "baseline_established", Some(2)),
            ("a", "wgc-d3d11", None, "no_change_observed", Some(2)),
            ("a", "wgc-d3d11", Some(2), "no_change_observed", Some(2)),
        ] {
            let mut session = session();
            let mut first = frame_on_route("a", "hash", "wgc-d3d11");
            first.composed_100ns = Some(2);
            apply_frame_observation(&mut session, &first);
            let mut next = frame_on_route(window, "hash", route);
            next.composed_100ns = stamp;
            let (report, _) = apply_frame_observation(&mut session, &next);
            assert_eq!(report["observationStatus"], status);
            assert_eq!(session.last_frame_composed_100ns, bound);
            next.outcome = Err(crate::providers::ProviderError::unavailable("Lost target"));
            apply_frame_observation(&mut session, &next);
            assert!(session.last_frame_composed_100ns.is_none());
        }
    }

    #[test]
    fn delayed_frame_observations_cannot_replace_a_newer_baseline() {
        let mut session = session();
        let older = frame_on_route("a", "old", "other-route");
        let mut newer = frame_observation("a", "new");
        newer.observed_at = older.observed_at + Duration::from_millis(1);
        apply_frame_observation(&mut session, &newer);
        let (report, event) = apply_frame_observation(&mut session, &older);
        assert_eq!(report["observationStatus"], json!("stale_observation"));
        assert_eq!(report["baselineUnchanged"], json!(true));
        assert_eq!(event.unwrap()["type"], json!("frame_observation_discarded"));
        assert_eq!(session.last_frame_hash.as_deref(), Some("new"));
        assert_eq!(session.screenshots_started, 2);
        assert_eq!(session.last_frame_route, Some("test-frame"));

        let mut failed = older;
        failed.outcome = Err(crate::providers::ProviderError::unavailable("Old failure."));
        apply_frame_observation(&mut session, &failed);
        assert_eq!(session.last_frame_hash.as_deref(), Some("new"));
    }

    #[test]
    fn late_capture_failure_keeps_discard_status_and_provider_diagnostics() {
        let mut session = session();
        let mut late = frame_observation("a", "unused");
        let mut current = frame_observation("a", "new");
        current.observed_at = late.observed_at + Duration::from_millis(1);
        apply_frame_observation(&mut session, &current);
        let mut error = crate::providers::ProviderError::unavailable("Capture failed.");
        error.payload.extend(json!({
            "observationStatus": "unavailable", "observationCompleted": false,
            "captureAttempted": true, "captureReliable": false, "minimizedWakeApplied": true,
            "foregroundPreserved": true, "cursorPreserved": false, "degradedReason": "readback_failed",
        }).as_object().unwrap().clone());
        late.evidence = error.payload.clone();
        late.evidence.insert("verified".into(), json!(false));
        late.evidence.insert("error".into(), json!({"code": error.code, "message": error.message}));
        late.outcome = Err(error);
        let (report, event) = apply_frame_observation(&mut session, &late);
        let mut event = event.unwrap();
        event.insert("seq".into(), json!(1));
        let (_, receipt) = frame_event_receipt(&event).unwrap();
        let mut evidence = JsonObject::new();
        evidence.insert("windowRefreshApplied".into(), json!(false));
        let tool = crate::catalog::tool_by_name("observe.snapshot").unwrap();
        let result = finish_snapshot(&tool, now_ms(), JsonObject::new(), evidence, Some(report), late.outcome.err());
        assert_eq!(result["ok"], false);
        assert_eq!(result["error"]["code"], "provider_unavailable");
        assert_eq!(result["evidence"]["degradedReason"], "readback_failed");
        assert_eq!(result["evidence"]["windowRefreshApplied"], false);
        assert_eq!(session.last_frame_hash.as_deref(), Some("new"));
        let summary = crate::result::summarize_evidence(result.get("evidence"));
        for view in [&result["data"], &result["evidence"], &result["data"]["frameObservation"],
            &summary["frameObservation"], &receipt] {
            assert_eq!(view["observationStatus"], "stale_observation");
            assert_eq!(view["discardedReason"], "newer_frame_observation_already_applied");
            assert_eq!(view["baselineUnchanged"], true);
            assert_eq!(view["minimizedWakeApplied"], true);
            assert_eq!(view["cursorPreserved"], false);
            assert_eq!(view["visualChangeObserved"], Value::Null);
            assert_eq!(view["verified"], false);
        }
    }

    #[test]
    fn delayed_window_summaries_do_not_regress_state_or_emit_reverse_changes() {
        let mut session = session();
        session.last_refreshed_at = 100;
        session.window_summary = vec![win("new", "New", false, 0)];
        session.window_summary_complete = true;
        session.active_window_hash = Some("new".to_string());
        let older = Instant::now();
        session.last_window_observed_at = Some(older + Duration::from_millis(1));
        let (events, applied) = refresh_window_summary(
            &mut session, WindowSummary { windows: vec![win("old", "Old", false, 0)], complete: true },
            Some("old".to_string()), 50, older,
        );
        assert!(!applied);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["type"], json!("window_observation_discarded"));
        assert_eq!(session.last_refreshed_at, 100);
        assert_eq!(session.window_summary[0]["windowHandleHash"], json!("new"));
        assert_eq!(session.active_window_hash.as_deref(), Some("new"));
    }

    #[test]
    fn presence_conditions_require_completed_negative_observations() {
        let not_found = crate::providers::ProviderError::new(
            "target_not_found", "No matching content.",
            json!({
                "route": "test", "observationCompleted": true, "observationStatus": "not_found",
            }).as_object().unwrap().clone(),
        );
        assert!(evaluate_presence_observation("text_absent", Err(not_found.clone())).unwrap().0);
        assert!(!evaluate_presence_observation("text_present", Err(not_found.clone())).unwrap().0);
        assert!(evaluate_presence_observation("uia_absent", Err(not_found.clone())).unwrap().0);
        assert!(!evaluate_presence_observation("uia_present", Err(not_found.clone())).unwrap().0);
        for (completed, status) in [
            (None, None), (Some(false), Some("not_found")), (Some(true), Some("incomplete")),
            (Some(false), Some("unavailable")),
        ] {
            let mut error = not_found.clone();
            error.payload.insert("observationCompleted".to_string(), json!(completed));
            error.payload.insert("observationStatus".to_string(), json!(status));
            assert!(evaluate_presence_observation("uia_absent", Err(error.clone())).is_err());
            assert!(evaluate_presence_observation("text_absent", Err(error)).is_err());
        }
        assert!(!evaluate_presence_observation("text_absent", Ok(JsonObject::new())).unwrap().0);
    }

    #[test]
    fn window_wait_checks_exact_title_even_with_a_window_hash() {
        let query = json!({"windowHandleHash":"abc", "titleExact":" 报告 A ", "processId":42});
        let observe = |title: &str, complete: bool, pid: u32| {
            let list = json!({"observationCompleted":true, "windows":[{
                "windowHandleHash":"abc", "title":title, "titleReadComplete":complete, "processId":pid
            }]});
            match_window_list(query.as_object().unwrap(), list.as_object().unwrap())
        };
        assert!(evaluate_presence_observation("window_present", observe(" 报告 A ", true, 42)).unwrap().0);
        for title in ["报告 A", " 报告 a ", " 报告 A - Copy"] {
            assert!(evaluate_presence_observation("window_absent", observe(title, true, 42)).unwrap().0);
        }
        let missing = evaluate_presence_observation("window_absent", observe(" 报告 A ", false, 42)).unwrap_err();
        assert_eq!(missing.payload["degradedReason"], "window_title_unavailable");
        assert!(evaluate_presence_observation("window_absent", observe(" 报告 A ", false, 43)).unwrap().0);
    }

    #[test]
    fn window_wait_incomplete_title_or_class_is_not_a_negative_match() {
        let query = json!({"titleContains":"KEY", "className":"Editor", "processName":"editor"});
        let known = json!({"title":"Longer KEY", "className":"Editor", "processName":"editor"});
        let observe = |windows: Value| {
            let list = json!({"observationCompleted":true, "windows":windows});
            match_window_list(query.as_object().unwrap(), list.as_object().unwrap())
        };
        for (candidate, reason) in [
            (json!({"title":"Long", "titleReadComplete":false, "className":"Editor", "processName":"editor"}),
                "window_title_unavailable"),
            (json!({"title":"KEY", "className":"", "processName":"editor"}), "window_class_name_unavailable"),
        ] {
            let err = evaluate_presence_observation("window_absent", observe(json!([candidate]))).unwrap_err();
            assert_eq!(err.code, "provider_unavailable");
            assert_eq!(err.payload["degradedReason"], reason);
            assert_eq!(err.payload["enumerationComplete"], true);
            assert_eq!(err.payload["searchComplete"], false);
            assert_eq!(err.payload["observationCompleted"], false);

            for windows in [json!([candidate, known]), json!([known, candidate])] {
                let hit = observe(windows).unwrap();
                assert_eq!(hit["window"], known);
                assert_eq!(hit["searchComplete"], false);
                assert_eq!(hit["observationCompleted"], true);
            }

            let mut excluded = candidate;
            excluded["processName"] = json!("other");
            let (absent, _) = evaluate_presence_observation("window_absent", observe(json!([excluded]))).unwrap();
            assert!(absent);
        }
        let empty = json!({"title":"", "titleReadComplete":true, "className":"", "processName":""});
        let (absent, _) = evaluate_presence_observation("window_absent", observe(json!([empty]))).unwrap();
        assert!(absent);
    }

    #[test]
    fn window_wait_distinguishes_identical_titles_in_different_processes() {
        let query = json!({"titleContains":"Report", "processName":"editor", "processId":42});
        let first = json!({"title":"Report", "processName":"Editor", "processId":41});
        let second = json!({"title":"Report", "processName":"Editor", "processId":42});
        let observe = |windows: Value| {
            let list = json!({"observationCompleted":true, "windows":windows});
            match_window_list(query.as_object().unwrap(), list.as_object().unwrap())
        };
        let found = observe(json!([first, second])).unwrap();
        assert_eq!(found["window"], second);
        assert_eq!(found["requestedProcessId"], 42);
        let (absent, evidence) = evaluate_presence_observation("window_absent", observe(json!([
            first, {"title":"Other", "processId":0}, {"processId":41},
        ]))).unwrap();
        assert!(absent);
        assert_eq!(evidence["requestedProcessId"], 42);
        assert_eq!(evidence["searchComplete"], true);
    }

    #[test]
    fn window_wait_unreadable_process_id_does_not_prove_absence() {
        let query = json!({"processId":42.0});
        let observe = |windows: Value| {
            let list = json!({"observationCompleted":true, "windows":windows});
            match_window_list(query.as_object().unwrap(), list.as_object().unwrap())
        };
        for unknown in [json!({}), json!({"processId":0}), json!({"processId":"42"})] {
            let err = evaluate_presence_observation("window_absent", observe(json!([unknown]))).unwrap_err();
            assert_eq!(err.code, "provider_unavailable");
            assert_eq!(err.payload["degradedReason"], "window_process_id_unavailable");
            assert_eq!(err.payload["observationCompleted"], false);
            assert_eq!(err.payload["requestedProcessId"], 42);
            let hit = observe(json!([unknown, {"processId":42}])).unwrap();
            assert_eq!(hit["window"]["processId"], 42);
            assert_eq!(hit["searchComplete"], false);
        }
    }

    #[test]
    fn window_wait_rejects_unsupported_selectors_before_polling() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for condition in ["window_present", "window_absent"] {
            for (mut args, path) in [
                (json!({"query":{"processId":42,"titleContain":"wrong"}}), "$.query.titleContain"),
                (json!({"windowHandleHash":"fixture","query":{"name":"wrong"}}), "$.query.name"),
                (json!({"query":{"titleContains":"  "}}), "$.query.titleContains"),
                (json!({"query":{"titleExact":"  "}}), "$.query.titleExact"),
                (json!({"query":{"titleExact":"A", "titleContains":"A"}}), "$.query.titleExact"),
                (json!({"query":{}}), "$.query"),
                (json!({}), "$.query"),
            ] {
                args["condition"] = json!(condition);
                let result = runtime.run_tool("observe.waitFor", &args);
                assert_eq!(result["error"]["code"], "validation_failed", "{args}");
                let ev = &result["evidence"];
                assert_eq!(ev["inputPath"], path);
                assert_eq!(ev["attempts"], 0);
                assert_eq!(ev["conditionVerified"], false);
                assert_eq!(ev["matched"], false);
            }
        }
    }

    #[test]
    fn window_wait_rejects_invalid_or_inapplicable_process_ids_before_observing() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let check = |condition: &str, pid: Value, reason: &str| {
            let res = runtime.run_tool("observe.waitFor", &json!({
                "condition":condition, "query":{"titleContains":"Report", "processId":pid},
            }));
            assert_eq!(res["error"]["code"], "validation_failed");
            let ev = &res["evidence"];
            assert_eq!(ev["inputPath"], "$.query.processId");
            assert_eq!(ev["degradedReason"], reason);
            assert_eq!(ev["attempts"], 0);
            for field in ["matched", "conditionVerified", "captureAttempted", "dispatched"] {
                assert_eq!(ev[field], false, "{field}");
            }
        };
        for pid in [Value::Null, json!(0), json!(-1), json!(0x1_0000_0000u64), json!(1.5), json!("42"), json!(true)] {
            check("window_absent", pid, "wait_process_id_invalid");
        }
        check("uia_present", json!(42), "wait_process_id_unsupported");
        assert_eq!(window_process_id(&json!(1)), Some(1));
        assert_eq!(window_process_id(&json!(u32::MAX)), Some(u32::MAX));
    }

    #[test]
    fn window_wait_unreadable_process_name_cannot_verify_absence() {
        let query = json!({"windowHandleHash":"abc", "processName":"editor"});
        let list = json!({
            "route":"win32-window-query", "windowHandleHash":"abc", "count":1,
            "windows":[{"windowHandleHash":"abc", "processName":""}],
            "truncated":false, "observationCompleted":true, "enumerationScope":"visible_top_level",
        });
        let sample = match_window_list(query.as_object().unwrap(), list.as_object().unwrap());
        let error = evaluate_presence_observation("window_absent", sample).unwrap_err();
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        let mut result = runtime.wait_for_provider_failure(&tool, now_ms(), error, 1, Instant::now(), None);
        assert_eq!(result["error"]["code"], "provider_unavailable");
        let evidence = result.get_mut("evidence").unwrap().as_object_mut().unwrap();
        attach_wait_observation(evidence, window::SessionObservation {
            foreground_preserved: Some(true), cursor_preserved: Some(false),
        });
        assert_eq!(evidence["degradedReason"], "window_process_name_unavailable");
        assert_eq!(evidence["observationStatus"], "incomplete");
        assert_eq!(evidence["enumerationComplete"], true);
        assert_eq!(evidence["foregroundPreserved"], true);
        assert_eq!(evidence.get("visualChangeObserved"), Some(&Value::Null));
        for key in ["route", "windowHandleHash", "enumerationScope", "count", "truncated"] {
            assert_eq!(evidence[key], list[key]);
        }
        for key in ["searchComplete", "observationCompleted", "matched", "conditionVerified", "verified",
            "captureAttempted", "minimizedWakeAttempted", "dispatched", "cursorPreserved", "backgroundSafe"] {
            assert_eq!(evidence[key], false, "{key}");
        }
    }

    #[test]
    fn window_wait_counts_only_definite_matches_after_a_complete_search() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        let query = json!({"className":"Report"});
        let first = json!({"className":"Report", "windowHandleHash":"first"});
        let other = json!({"className":"Other", "windowHandleHash":"other"});
        let second = json!({"className":"Report", "windowHandleHash":"second"});
        let unknown = json!({"className":"", "windowHandleHash":"unknown"});
        for (windows, truncated, expected) in [
            (json!([other, first]), false, Some(json!(1))),
            (json!([first, second]), false, Some(json!(2))),
            (json!([first, unknown]), false, None),
            (json!([first]), true, None),
        ] {
            let list = json!({"observationCompleted":!truncated, "truncated":truncated,
                "count":windows.as_array().unwrap().len(), "windows":windows});
            let payload = match_window_list(query.as_object().unwrap(), list.as_object().unwrap()).unwrap();
            let wait = runtime.wait_for_matched(&tool, now_ms(), "window_present", 1, Instant::now(), payload);
            assert_eq!(wait["data"]["window"], first);
            for part in ["data", "evidence"] {
                assert_eq!(wait[part]["conditionVerified"], true);
                assert_eq!(wait[part]["searchComplete"], expected.is_some());
                assert_eq!(wait[part].get("windowMatchCount"), expected.as_ref());
            }
        }
    }

    #[test]
    fn window_wait_unreadable_process_name_allows_a_later_match_and_independent_exclusions() {
        let query = json!({"className":"Editor", "processName":"editor"});
        let known = json!({"className":"Editor", "processName":"EDITOR"});
        let unknown = json!({"className":"Editor", "processName":""});
        let other_match = json!({"className":"Editor", "processName":"editor"});
        let excluded = json!({"className":"Other", "processName":""});
        for (windows, enumerated, complete) in [
            (json!([unknown, known]), true, false),
            (json!([known, other_match, unknown]), true, false),
            (json!([known, excluded, other_match]), true, true),
            (json!([known]), false, false),
        ] {
            let list = json!({"observationCompleted":enumerated, "windows":windows});
            let sample = match_window_list(query.as_object().unwrap(), list.as_object().unwrap());
            let (matched, found) = evaluate_presence_observation("window_present", sample).unwrap();
            assert!(matched);
            assert_eq!(found["window"], known);
            assert_eq!(found["observationCompleted"], true);
            assert_eq!(found["enumerationComplete"], enumerated);
            assert_eq!(found["searchComplete"], complete);
        }

        for candidate in [json!({"className":"Other", "processName":""}),
            json!({"className":"Editor", "processName":"other"})] {
            let list = json!({"observationCompleted":true, "windows":[candidate]});
            let sample = match_window_list(query.as_object().unwrap(), list.as_object().unwrap());
            let (absent, evidence) = evaluate_presence_observation("window_absent", sample).unwrap();
            assert!(absent);
            assert_eq!(evidence["searchComplete"], true);
            assert_eq!(evidence["windowMatchCount"], 0);
            assert_eq!(evidence["observationStatus"], "not_found");
        }
    }

    #[test]
    fn wait_for_provider_failure_preserves_the_last_observation_and_timeout_context() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        let previous = json!({"observationCompleted": true, "observationStatus": "not_found"});
        let result = runtime.wait_for_provider_failure(
            &tool, now_ms(), crate::providers::ProviderError::unavailable("Provider read failed."),
            3, Instant::now(), Some(previous.as_object().unwrap().clone()),
        );
        assert_eq!(result["ok"], json!(false));
        assert_eq!(result["evidence"]["attempts"], json!(3));
        assert_eq!(result["evidence"]["lastObservation"], previous);
        assert_eq!(result["evidence"]["conditionVerified"], json!(false));
        assert_eq!(result["evidence"]["verified"], json!(false));
    }

    #[test]
    fn image_match_budget_failure_does_not_verify_presence_or_absence_at_any_evidence_level() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        let error = vision::TemplateSearchBudgetExceeded {
            sample_comparisons: 7, sample_comparison_budget: 7,
            phase: vision::TemplateSearchPhase::Exact, best_candidate_score: Some(0.99),
        }.into_provider_error(json!({
            "captureRoute": "wgc-d3d11", "captureProduced": true,
            "foregroundPreserved": null, "cursorPreserved": false, "backgroundSafe": false,
            "windowMinimizedBefore": true, "windowMinimizedAfter": false, "windowStateChanged": true,
        }).as_object().unwrap().clone());
        for condition in ["image_present", "image_absent"] {
            assert_eq!(
                evaluate_presence_observation(condition, Err(error.clone())).unwrap_err().code,
                "budget_exceeded",
            );
        }
        let previous = json!({"observationCompleted": true, "observationStatus": "not_found"});
        let result = runtime.wait_for_provider_failure(
            &tool, now_ms(), error, 2, Instant::now(), Some(previous.as_object().unwrap().clone()),
        );
        for level in ["summary", "standard", "debug"] {
            let formatted = crate::result::apply_evidence_level(
                result.clone(), Some(level), Some(&json!(1)),
            );
            assert_eq!(formatted["ok"], json!(false));
            assert_eq!(formatted["error"]["code"], json!("budget_exceeded"));
            assert_eq!(formatted["error"]["nextAction"], json!(vision::IMAGE_MATCH_BUDGET_NEXT_ACTION));
            let evidence = &formatted["evidence"];
            assert_eq!(evidence["imageMatch"], result["evidence"]["imageMatch"]);
            assert_eq!(evidence["observationCompleted"], json!(false));
            assert_eq!(evidence["observationStatus"], json!("incomplete"));
            assert_eq!(evidence["lastObservation"], previous);
            assert_eq!(evidence["foregroundPreserved"], Value::Null);
            assert_eq!(evidence["cursorPreserved"], json!(false));
            assert_eq!(evidence["windowStateChanged"], json!(true));
            assert_eq!(evidence["attempts"], json!(2));
            for key in ["matched", "conditionVerified", "verified", "backgroundSafe"] {
                assert_eq!(evidence[key], json!(false), "{key}");
            }
            assert!(!formatted.contains_key("data"));
        }
        assert!(runtime.state.read().unwrap().targets.is_empty());
    }

    #[test]
    fn completed_image_observations_keep_comparison_evidence_in_matched_waits() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        let image_match = json!({
            "attempted": true, "completed": true, "sampleComparisons": 2,
            "sampleComparisonBudget": 2, "budgetExceeded": false, "phase": "direct",
            "bestCandidateScore": null, "budgetScope": "alpha_gte_128_pixel_rgb_comparisons_only",
        });
        let payload = json!({
            "route": "image-template", "observationCompleted": true, "observationStatus": "not_found",
            "imageMatch": image_match, "dispatched": false, "verified": false, "visualChangeObserved": null,
        }).as_object().unwrap().clone();
        let error = crate::providers::ProviderError::new(
            "target_not_found", "No image match.", payload.clone(),
        );
        assert!(evaluate_presence_observation("image_absent", Err(error)).unwrap().0);
        let result = runtime.wait_for_matched(
            &tool, now_ms(), "image_absent", 1, Instant::now(), payload,
        );
        for destination in [&result["data"], &result["evidence"], &result["data"]["lastObservation"]] {
            assert_eq!(destination["imageMatch"], image_match);
            assert_eq!(destination["dispatched"], json!(false));
            assert_eq!(destination["verified"], json!(false));
            assert_eq!(destination["visualChangeObserved"], Value::Null);
            assert!(destination.get("visualChangeObserved").is_some());
        }
        assert_eq!(result["data"]["conditionVerified"], json!(true));
        assert_eq!(result["data"]["verified"], json!(false));
    }

    #[cfg(windows)]
    #[test]
    fn native_wait_rejects_invalid_strategy_without_capture_or_verified_absence() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for condition in ["frame_changed", "text_absent", "image_absent"] {
            let result = runtime.run_tool("observe.waitFor", &json!({
                "condition": condition,
                "query": {
                    "windowHandleHash": "not-a-window", "text": "expected",
                    "templateBase64": "invalid", "minimizedStrategy": "restore",
                },
                "timeoutMs": 50, "intervalMs": 50,
            }));
            assert_eq!(result["ok"], json!(false));
            assert_eq!(result["error"]["code"], json!("validation_failed"));
            let evidence = &result["evidence"];
            assert_eq!(evidence["degradedReason"], json!("minimized_strategy_invalid"));
            assert_eq!(evidence["captureAttempted"], json!(false));
            assert_eq!(evidence["captureProduced"], json!(false));
            assert_eq!(evidence["observationCompleted"], json!(false));
            assert_eq!(evidence["matched"], json!(false));
            assert_eq!(evidence["conditionVerified"], json!(false));
            assert_eq!(evidence["verified"], json!(false));
            assert_eq!(evidence["attempts"], json!(if condition == "frame_changed" { 0 } else { 1 }));
            assert!(evidence.get("templatePngStage").is_none());
        }
    }

    #[cfg(windows)]
    #[test]
    fn missing_ocr_target_skips_recognition_without_verifying_absence() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for condition in ["text_present", "text_absent"] {
            let result = runtime.run_tool("observe.waitFor", &json!({
                "condition": condition, "timeoutMs": 50, "intervalMs": 50,
                "query": {"windowHandleHash": "not-a-window", "text": "Save", "minimizedStrategy": "background_wake"},
            }));
            let evidence = &result["evidence"];
            assert_eq!(result["error"]["code"], "target_not_found");
            assert_eq!(evidence["conditionVerified"], false);
            assert_eq!(evidence["matched"], false);
            for view in [evidence, &evidence["firstVisualObservation"], &evidence["latestVisualObservation"]] {
                assert_eq!(view["captureRoute"], "none");
                assert!(view.get("ocrCleanup").is_none());
                for key in ["ocrRecognitionAttempted", "ocrRecognitionCompleted", "ocrResultDelivered",
                    "minimizedWakeAttempted", "captureAttempted", "observationCompleted", "dispatched", "verified"] {
                    assert_eq!(view[key], false, "{condition} {key}");
                }
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn invalid_image_wait_template_reports_no_wake_at_every_level() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for (encoded, stage) in [("!", "base64_decode"), ("YWJj", "png_validation")] {
            for condition in ["image_present", "image_absent"] {
                let result = runtime.run_tool("observe.waitFor", &json!({
                    "condition": condition, "timeoutMs": 50, "intervalMs": 50,
                    "query": { "windowHandleHash": "not-a-window", "minimizedStrategy": "background_wake",
                        "templateBase64": encoded },
                }));
                let evidence = &result["evidence"];
                assert_eq!(result["ok"], false);
                assert_eq!(evidence["conditionVerified"], false);
                assert_eq!(evidence["matched"], false);
                for view in [evidence, &evidence["firstVisualObservation"], &evidence["latestVisualObservation"]] {
                    assert_eq!(view["templatePngStage"], stage);
                    assert_eq!(view["captureRoute"], "none");
                    assert_eq!(view["visualChangeObserved"], Value::Null);
                    for key in ["captureAttempted", "minimizedWakeAttempted", "minimizedWakeApplied",
                        "wokeFromMinimized", "dispatched", "observationCompleted", "verified"] {
                        assert_eq!(view[key], false, "{stage} {key}");
                    }
                }
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn image_region_validation_wait_does_not_verify_presence_or_absence() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for condition in ["image_present", "image_absent"] {
            let result = runtime.run_tool("observe.waitFor", &json!({
                "condition": condition, "timeoutMs": 50, "intervalMs": 50,
                "query": {
                    "windowHandleHash": "not-a-window", "minimizedStrategy": "background_wake",
                    "region": null, "templateBase64": "!",
                }
            }));
            let evidence = &result["evidence"];
            println!("image-region-wait-probe={}", json!({
                "condition": condition, "ok": result["ok"], "error": result["error"],
                "evidence": evidence,
            }));
            assert_eq!(result["ok"], json!(false));
            assert_eq!(result["error"]["code"], json!("validation_failed"));
            assert_eq!(evidence["degradedReason"], json!("image_region_invalid"));
            assert_eq!(evidence["inputPath"], json!("$.query.region"));
            assert_eq!(evidence["route"], json!("none"));
            assert_eq!(evidence["attempts"], json!(1));
            for key in [
                "regionValidated", "captureAttempted", "captureProduced", "templatePngDecodeAttempted",
                "minimizedWakeAttempted", "dispatched", "observationCompleted", "matched",
                "conditionVerified", "verified",
            ] {
                assert_eq!(evidence[key], json!(false), "{key}");
            }
            assert!(evidence.get("templatePngStage").is_none());
            assert!(!result.contains_key("data"));
        }
        assert!(runtime.state.read().unwrap().targets.is_empty());
    }

    #[test]
    fn uia_wait_target_supports_semantic_routing_without_dispatching_input() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        let sample = json!({
            "route":"uia", "target":{"targetId":"uia:wait", "runtimeIdHash":"wait"},
            "observationCompleted":true, "observationStatus":"found", "dispatched":false, "verified":false,
        });
        let payload = uia_wait_observation(sample.as_object().unwrap().clone()).unwrap();
        let result = runtime.wait_for_matched(&tool, now_ms(), "uia_present", 1, Instant::now(), payload);
        assert_eq!(result["data"]["conditionVerified"], true);
        assert_eq!(result["data"]["verified"], false);
        assert_eq!(result["data"]["target"]["kind"], "uia");
        assert_eq!(result["data"]["target"]["runtimeIdHash"], "wait");
        assert_eq!(result["data"]["lastObservation"]["target"]["route"], "uia");
        for mode in ["auto", "semantic"] {
            let action = runtime.run_tool("action.interact", &json!({
                "targetId":result["data"]["targetId"], "executionMode":mode, "action":"scroll", "deltaY":0,
            }));
            assert_eq!(action["ok"], true, "{action:?}");
            assert_eq!(action["evidence"]["route"], "uia-semantic");
            assert_eq!(action["evidence"]["dispatchPrimitiveAttempts"], 0);
            assert_eq!(action["evidence"]["verified"], false);
        }
        for condition in ["uia_present", "uia_absent"] {
            let failure = uia_wait_observation(JsonObject::new());
            let err = evaluate_presence_observation(condition, failure).unwrap_err();
            assert_eq!(err.payload["targetStored"], false);
            assert_eq!(err.payload["observationCompleted"], false);
        }
    }

    #[cfg(windows)]
    #[test]
    fn uia_wait_keeps_intermediate_changes_and_missing_samples_after_recovery() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        let mut pacer = WaitPacer::polling(50);
        let stable = json!({
            "route":"uia", "foregroundPreserved":true, "cursorPreserved":true,
            "backgroundSafe":true, "dispatched":false, "observationStatus":"not_found",
            "observationCompleted":true, "uiaSearchTiming":{"elapsedMs":5},
        }).as_object().unwrap().clone();
        pacer.record_uia_sample(&Ok(stable.clone()));
        let mut changed = stable.clone();
        changed.remove("foregroundPreserved");
        changed.insert("cursorPreserved".to_string(), json!(false));
        changed.insert("backgroundSafe".to_string(), json!(false));
        pacer.record_uia_sample(&Ok(changed));
        let absent = Err(crate::providers::ProviderError::new("target_not_found", "Missing", stable.clone()));
        pacer.record_uia_sample(&absent);
        let (matched, payload) = evaluate_presence_observation("uia_absent", absent).unwrap();
        assert!(matched);
        let mut result = runtime.wait_for_matched(&tool, now_ms(), "uia_absent", 3, Instant::now(), payload);
        pacer.attach(&mut result);
        assert_eq!(result["data"]["lastObservation"], json!(stable));
        for key in ["data", "evidence"] {
            let view = result.get_mut(key).unwrap().as_object_mut().unwrap();
            assert_eq!(view["conditionVerified"], true);
            assert_eq!(view["verified"], false);
            assert_eq!(view["dispatched"], false);
            assert_eq!(view["backgroundSafe"], false);
            assert_eq!(view["uiaSearchTiming"]["elapsedMs"], 5);
            let outer = window::SessionObservation { foreground_preserved: Some(true), cursor_preserved: Some(true) };
            attach_wait_observation(view, outer);
            assert_eq!(view["providerObservation"].get("foregroundPreserved"), Some(&Value::Null));
            assert_eq!(view["providerObservation"]["cursorPreserved"], false);
            assert!(!view.contains_key("wgcCursorSettingFailureCount"));
        }
    }

    #[cfg(windows)]
    #[test]
    fn uia_wait_keeps_samples_on_provider_and_subscription_failures() {
        let mut pacer = WaitPacer::polling(50);
        let first = json!({"foregroundPreserved":false,"cursorPreserved":true,"backgroundSafe":false});
        pacer.record_uia_sample(&Ok(first.as_object().unwrap().clone()));
        for provider_failed in [false, true] {
            let mut result = json!({"evidence":{"degradedReason":"original_failure","conditionVerified":false}})
                .as_object().unwrap().clone();
            if provider_failed {
                pacer.record_uia_sample(&Err(crate::providers::ProviderError::new("timeout", "Expired", JsonObject::new())));
            }
            pacer.attach(&mut result);
            let evidence = &result["evidence"];
            assert_eq!(evidence["foregroundPreserved"], false);
            assert_eq!(evidence.get("cursorPreserved"), Some(&json!((!provider_failed).then_some(true))));
            assert_eq!(evidence["backgroundSafe"], false);
            assert_eq!(evidence["conditionVerified"], false);
            assert_eq!(evidence["degradedReason"], "original_failure");
        }
    }

    #[test]
    fn uia_wait_preserves_search_selection_without_verifying_an_action() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        let payload = json!({
            "route": "uia", "requestedIndex": 2, "uiaSearchTiming": {"elapsedMs": 8},
            "captureRoute": "none", "minimizedWakeAttempted": false, "searchComplete": true,
            "observationCompleted": true, "observationStatus": "not_found",
            "dispatched": false, "verified": false, "visualChangeObserved": null,
        });
        let result = runtime.wait_for_matched(
            &tool, now_ms(), "uia_absent", 1, Instant::now(), payload.as_object().unwrap().clone(),
        );
        for view in [&result["data"], &result["evidence"]] {
            assert_eq!(view["conditionVerified"], true);
            for key in ["requestedIndex", "uiaSearchTiming", "captureRoute", "minimizedWakeAttempted",
                "dispatched", "verified", "visualChangeObserved"] {
                assert_eq!(view.get(key), Some(&payload[key]), "{key}");
            }
        }
    }

    #[test]
    fn wait_for_conditions_do_not_verify_the_cause_of_an_observed_result() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        let result = runtime.wait_for_matched(
            &tool, now_ms(), "text_absent", 1, Instant::now(),
            json!({"observationCompleted": true, "observationStatus": "not_found",
                "occurrence": 1, "matchCount": 1, "totalLines": 3, "ocrRegion":{"left":5,"top":6,"width":30,"height":20}})
                .as_object().unwrap().clone(),
        );
        for view in [&result["data"], &result["evidence"]] {
            assert_eq!(view["occurrence"], 1);
            assert_eq!(view["matchCount"], 1);
            assert_eq!(view["totalLines"], 3);
            assert_eq!(view["ocrRegion"]["left"], 5);
        }
        assert_eq!(result["data"]["conditionVerified"], json!(true));
        assert_eq!(result["data"]["verified"], json!(false));
        assert_eq!(result["data"]["lastObservation"]["observationStatus"], json!("not_found"));
    }

    #[test]
    fn wait_for_retains_native_cleanup_without_promoting_session_or_action_verification() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        let payload = json!({
            "observationCompleted": true, "observationStatus": "not_found",
            "wgcCleanup": { "apiAcknowledged": true, "resourceReleaseVerified": false },
            "ocrCleanup": { "apiAcknowledged": true, "resourceReleaseVerified": false },
            "ocrRecognitionAttempted": true, "ocrRecognitionCompleted": true, "ocrResultDelivered": true,
            "foregroundPreserved": null, "cursorPreserved": false, "backgroundSafe": false,
        });
        let result = runtime.wait_for_matched(
            &tool, now_ms(), "text_absent", 1, Instant::now(), payload.as_object().unwrap().clone(),
        );
        for destination in ["data", "evidence"] {
            assert_eq!(result[destination]["wgcCleanup"], payload["wgcCleanup"]);
            assert_eq!(result[destination]["ocrCleanup"], payload["ocrCleanup"]);
            assert_eq!(result[destination]["ocrRecognitionAttempted"], true);
            assert_eq!(result[destination]["ocrRecognitionCompleted"], json!(true));
            assert_eq!(result[destination]["ocrResultDelivered"], json!(true));
            assert_eq!(result[destination]["foregroundPreserved"], json!(null));
            assert_eq!(result[destination]["cursorPreserved"], json!(false));
            assert_eq!(result[destination]["backgroundSafe"], json!(false));
            assert_eq!(result[destination]["conditionVerified"], json!(true));
            assert_eq!(result[destination]["verified"], json!(false));
        }
    }

    #[cfg(windows)]
    #[test]
    fn visual_wait_sequence_keeps_first_wake_and_raw_results_when_a_condition_matches() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        for (condition, route) in [("text_present", "winrt-ocr"), ("image_present", "image-template")] {
            let first = json!({
                "route": route, "captureRoute": "wgc-d3d11", "captureProduced": true,
                "wgcCursorSettingAcknowledged": false, "wgcCursorSettingError": "initial",
                "wgcFrameTiming": {"withinCaptureInterval":true, "applicationRedrawVerified":false},
                "observationCompleted": true, "observationStatus": "not_found",
                "windowMinimizedBefore": true, "windowMinimizedAfter": false, "windowStateChanged": true,
                "minimizedWakeAttempted": true, "minimizedWakeApplied": true, "wokeFromMinimized": true,
                "wakeForegroundPreserved": true, "zOrderLowered": true,
                "foregroundPreserved": true, "cursorPreserved": true, "backgroundSafe": true,
            }).as_object().cloned().unwrap();
            let negative = crate::providers::ProviderError::new("target_not_found", "No matching content.", first.clone());
            let observed = retain_visual_wait_observation(None, Err(negative));
            let (matched, prior) = evaluate_presence_observation(condition, observed).unwrap();
            assert!(!matched);
            let latest = json!({
                "route": route, "captureRoute": "print-window", "captureProduced": true,
                "observationCompleted": true, "observationStatus": "found",
                "windowMinimizedBefore": false, "windowMinimizedAfter": false, "windowStateChanged": false,
                "minimizedWakeAttempted": false, "minimizedWakeApplied": false, "wokeFromMinimized": false,
                "foregroundPreserved": true, "cursorPreserved": true, "backgroundSafe": true,
                "target": { "targetId": "latest-visual-target", "kind": "image" },
            }).as_object().cloned().unwrap();
            let observation = retain_visual_wait_observation(Some(&prior), Ok(latest.clone()));
            let (matched, payload) = evaluate_presence_observation(condition, observation).unwrap();
            assert!(matched);
            let result = runtime.wait_for_matched(&tool, now_ms(), condition, 2, Instant::now(), payload);
            for destination in [&result["data"], &result["evidence"], &result["data"]["lastObservation"]] {
                assert_eq!(destination["visualWaitObservationScope"], json!("fixed_window_provider_samples"));
                assert_eq!(destination["windowMinimizedBefore"], json!(true));
                assert_eq!(destination["windowMinimizedAfter"], json!(false));
                assert_eq!(destination["windowStateChanged"], json!(true));
                assert_eq!(destination["windowStateChangeObserved"], json!(true));
                assert_eq!(destination["minimizedWakeAttempted"], json!(true));
                assert_eq!(destination["minimizedWakeApplied"], json!(true));
                assert_eq!(destination["wokeFromMinimized"], json!(true));
                assert_eq!(destination["wakeObservationScope"], json!("latest_recorded_wake_attempt"));
                assert_eq!(destination["firstVisualObservation"], prior["firstVisualObservation"]);
                assert_eq!(destination["firstVisualObservation"]["wgcFrameTiming"], first["wgcFrameTiming"]);
                assert!(destination.get("wgcFrameTiming").is_none());
                assert_eq!(destination["firstVisualObservation"]["error"]["code"], json!("target_not_found"));
                assert_eq!(destination["latestVisualObservation"], json!(latest));
                assert_eq!(destination["wgcCursorSettingFailureCount"], json!(1));
                assert_eq!(destination["lastWgcCursorSettingError"], json!("initial"));
                assert!(destination.get("wgcCursorSettingError").is_none());
                assert_eq!(destination["captureRoute"], json!("print-window"));
                assert_eq!(destination["dispatched"], json!(false));
                assert_eq!(destination["verified"], json!(false));
                assert_eq!(destination.get("visualChangeObserved"), Some(&Value::Null));
                assert!(destination.get("frameWaitObservationScope").is_none());
            }
            assert_eq!(result["data"]["conditionVerified"], json!(true));
            assert_eq!(result["data"]["target"], latest["target"]);
        }
    }

    #[cfg(windows)]
    #[test]
    fn visual_wait_sequence_keeps_intermediate_state_and_unsafe_or_unknown_session_samples() {
        let first = json!({
            "windowMinimizedBefore": false, "windowMinimizedAfter": false, "windowStateChanged": false,
            "minimizedWakeAttempted": false, "minimizedWakeApplied": false, "wokeFromMinimized": false,
            "foregroundPreserved": true, "cursorPreserved": true, "backgroundSafe": true,
            "observationCompleted": true, "observationStatus": "not_found",
        }).as_object().cloned().unwrap();
        for (foreground, cursor) in [
            (None, Some(true)), (Some(false), Some(true)),
            (Some(true), None), (Some(true), Some(false)), (Some(true), Some(true)),
        ] {
            let prior = retain_visual_wait_observation(None, Ok(first.clone())).unwrap();
            let middle = json!({
                "windowMinimizedBefore": true, "windowMinimizedAfter": false, "windowStateChanged": true,
                "minimizedWakeAttempted": true, "minimizedWakeApplied": true, "wokeFromMinimized": true,
                "foregroundPreserved": foreground, "cursorPreserved": cursor, "backgroundSafe": false,
                "observationCompleted": true, "observationStatus": "not_found",
            }).as_object().cloned().unwrap();
            let prior = retain_visual_wait_observation(Some(&prior), Ok(middle)).unwrap();
            let mut latest = retain_visual_wait_observation(Some(&prior), Ok(first.clone())).unwrap();
            assert_eq!(latest["windowStateChanged"], json!(false));
            assert_eq!(latest["windowStateChangeObserved"], json!(true));
            assert_eq!(latest["minimizedWakeApplied"], json!(true));
            assert_eq!(latest["foregroundPreserved"], json!(foreground));
            assert_eq!(latest["cursorPreserved"], json!(cursor));
            assert_eq!(latest["backgroundSafe"], json!(false));
            assert_eq!(latest["firstVisualObservation"], json!(first));
            assert_eq!(latest["latestVisualObservation"], json!(first));
            let outer = window::SessionObservation {
                foreground_preserved: Some(true), cursor_preserved: Some(true),
            };
            attach_wait_observation(&mut latest, outer);
            assert_eq!(latest["backgroundSafe"], json!(false));
            if foreground != Some(true) || cursor != Some(true) {
                assert_eq!(latest["providerObservation"]["foregroundPreserved"], json!(foreground));
                assert_eq!(latest["providerObservation"]["cursorPreserved"], json!(cursor));
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn visual_wait_sequence_failure_keeps_latest_diagnostics_and_prior_wake_without_verification() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        let first = json!({
            "windowMinimizedBefore": true, "windowMinimizedAfter": false, "windowStateChanged": true,
            "minimizedWakeAttempted": true, "minimizedWakeApplied": true, "wokeFromMinimized": true,
            "zOrderLowered": true, "wakeZOrderBoundary": "immediate_shell_predecessor",
            "foregroundPreserved": null, "cursorPreserved": true, "backgroundSafe": false,
            "observationCompleted": true, "observationStatus": "not_found",
            "wgcCleanup": { "primitiveAcknowledgements": 5, "resourceReleaseVerified": false },
        }).as_object().cloned().unwrap();
        let prior = retain_visual_wait_observation(None, Ok(first)).unwrap();
        let current = json!({
            "windowMinimizedBefore": true, "windowMinimizedAfter": true, "windowStateChanged": false,
            "minimizedWakeAttempted": true, "minimizedWakeApplied": false, "wokeFromMinimized": false,
            "wakeError": "latest wake failed", "captureStage": "background_wake",
            "captureAttempted": false, "captureProduced": false, "captureReliable": false,
            "foregroundPreserved": true, "cursorPreserved": true, "backgroundSafe": false,
            "observationCompleted": false, "observationStatus": "unavailable",
        }).as_object().cloned().unwrap();
        let original = crate::providers::ProviderError::new("provider_unavailable", "Latest provider failed.", current.clone());
        let error = retain_visual_wait_observation(Some(&prior), Err(original)).unwrap_err();
        let error = evaluate_presence_observation("image_absent", Err(error)).unwrap_err();
        let result = runtime.wait_for_provider_failure(&tool, now_ms(), error, 3, Instant::now(), Some(prior.clone()));
        for level in ["summary", "standard", "debug"] {
            let formatted = crate::result::apply_evidence_level(result.clone(), Some(level), Some(&json!(1)));
            let evidence = &formatted["evidence"];
            assert_eq!(formatted["error"]["code"], json!("provider_unavailable"));
            assert_eq!(formatted["error"]["message"], json!("Latest provider failed."));
            assert_eq!(evidence["lastObservation"], json!(prior));
            assert_eq!(evidence["firstVisualObservation"], prior["firstVisualObservation"]);
            assert_eq!(evidence["latestVisualObservation"]["minimizedWakeApplied"], json!(false));
            assert_eq!(evidence["latestVisualObservation"]["error"]["code"], json!("provider_unavailable"));
            assert_eq!(evidence["latestVisualObservation"]["error"]["message"], json!("Latest provider failed."));
            assert_eq!(evidence["captureStage"], json!("background_wake"));
            assert_eq!(evidence["wakeError"], json!("latest wake failed"));
            assert_eq!(evidence["minimizedWakeApplied"], json!(true));
            assert_eq!(evidence["windowStateChanged"], json!(false));
            assert_eq!(evidence["windowStateChangeObserved"], json!(true));
            assert_eq!(evidence["foregroundPreserved"], Value::Null);
            assert_eq!(evidence["backgroundSafe"], json!(false));
            assert!(evidence.get("wakeZOrderBoundary").is_none());
            assert!(evidence.get("wgcCleanup").is_none());
            for key in ["dispatched", "observationCompleted", "matched", "conditionVerified", "verified"] {
                assert_eq!(evidence[key], json!(false), "{key}");
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn visual_wait_sequence_does_not_fabricate_missing_state_or_capture_samples() {
        let first = json!({
            "windowMinimizedAfter": false, "windowStateChanged": null,
            "foregroundPreserved": null, "cursorPreserved": true, "backgroundSafe": false,
            "captureAttempted": false, "captureProduced": false,
            "observationCompleted": false, "observationStatus": "unavailable",
        }).as_object().cloned().unwrap();
        let prior = retain_visual_wait_observation(None, Ok(first.clone())).unwrap();
        let current = json!({
            "windowMinimizedBefore": false, "windowMinimizedAfter": false, "windowStateChanged": false,
            "minimizedWakeAttempted": false, "minimizedWakeApplied": false, "wokeFromMinimized": false,
            "foregroundPreserved": true, "cursorPreserved": true, "backgroundSafe": true,
            "captureAttempted": true, "captureProduced": true,
            "observationCompleted": true, "observationStatus": "not_found",
        }).as_object().cloned().unwrap();
        let latest = retain_visual_wait_observation(Some(&prior), Ok(current.clone())).unwrap();
        for key in [
            "windowMinimizedBefore", "windowStateChanged", "windowStateChangeObserved",
            "foregroundPreserved", "minimizedWakeAttempted", "minimizedWakeApplied",
        ] {
            assert_eq!(latest.get(key), Some(&Value::Null), "{key}");
        }
        assert_eq!(latest["backgroundSafe"], json!(false));
        assert_eq!(latest["captureProduced"], json!(true));
        assert_eq!(latest["firstVisualObservation"], json!(first));
        assert_eq!(latest["latestVisualObservation"], json!(current));
        assert_eq!(latest["firstVisualObservation"]["captureProduced"], json!(false));
    }

    #[cfg(windows)]
    #[test]
    fn visual_wait_sequence_missing_failure_sample_cannot_inherit_prior_success() {
        let baseline = json!({
            "foregroundPreserved": true, "cursorPreserved": true, "backgroundSafe": true,
            "minimizedWakeAttempted": true, "minimizedWakeApplied": true,
        }).as_object().cloned().unwrap();
        let prior = retain_visual_wait_observation(None, Ok(baseline)).unwrap();
        let current = json!({
            "foregroundPreserved": true, "degradedReason": "window_not_visible",
        }).as_object().cloned().unwrap();
        let error = crate::providers::ProviderError::new("provider_unavailable", "hidden", current);
        let failure = retain_visual_wait_observation(Some(&prior), Err(error)).unwrap_err().payload;
        assert_eq!(failure["foregroundPreserved"], json!(true));
        assert_eq!(failure.get("cursorPreserved"), Some(&Value::Null));
        assert!(failure["latestVisualObservation"].get("cursorPreserved").is_none());
        assert_eq!(failure["sessionObservationReason"], json!("user_session_observation_unavailable"));
        assert_eq!(failure["degradedReason"], json!("window_not_visible"));
        assert_eq!(failure["minimizedWakeApplied"], json!(true));
        for key in ["backgroundSafe", "dispatched", "verified"] {
            assert_eq!(failure[key], json!(false), "{key}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn frame_wait_sequence_missing_failure_samples_preserve_observed_changes_only() {
        let baseline = json!({
            "foregroundPreserved": true, "cursorPreserved": false, "backgroundSafe": false,
        }).as_object().cloned().unwrap();
        let error = crate::providers::ProviderError::new("provider_unavailable", "lost", JsonObject::new());
        let failure = frame_wait_capture_failure(error, Some(&baseline), Some(&baseline)).payload;
        assert_eq!(failure.get("foregroundPreserved"), Some(&Value::Null));
        assert_eq!(failure["cursorPreserved"], json!(false));
        assert_eq!(failure["sessionObservationReason"], json!("user_session_changed_during_operation"));
        assert!(failure["afterCapture"].get("foregroundPreserved").is_none());
        assert!(failure["afterCapture"].get("cursorPreserved").is_none());
        assert_eq!(failure["visualChangeObserved"], Value::Null);
        for key in ["backgroundSafe", "dispatched", "verified"] {
            assert_eq!(failure[key], json!(false), "{key}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn visual_wait_sequence_scope_does_not_apply_to_uia_window_queries_or_missing_selectors() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for arguments in [
            json!({
                "condition": "window_absent", "timeoutMs": 50, "intervalMs": 50,
                "query": { "windowHandleHash": "not-a-visual-wait-window" },
            }),
            json!({
                "condition": "uia_absent", "timeoutMs": 50, "intervalMs": 50,
                "query": { "windowHandleHash": "not-a-visual-wait-window", "name": "expected" },
            }),
            json!({ "condition": "text_absent", "query": { "text": "expected" } }),
            json!({ "condition": "image_absent", "query": { "templateBase64": "!" } }),
        ] {
            let result = runtime.run_tool("observe.waitFor", &arguments);
            let evidence = result.get("evidence").unwrap();
            for destination in result.get("data").into_iter().chain(std::iter::once(evidence)) {
                for key in [
                    "visualWaitObservationScope", "firstVisualObservation", "latestVisualObservation",
                    "frameWaitObservationScope",
                ] {
                    assert!(destination.get(key).is_none(), "{arguments}: {key}: {result:?}");
                }
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn requested_frame_failure_is_returned_and_buffered_without_cached_retries() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let start = runtime.run_tool("observe.start", &json!({"includeWindowSummary": false}));
        assert_eq!(start["ok"], json!(true));
        let session_id = start["data"]["sessionId"].as_str().unwrap();
        let mut observed = runtime.live_session(session_id).unwrap();
        let seeded_frame = frame_observation("baseline-target", "baseline-hash");
        observed.last_frame_hash = Some("baseline-hash".to_string());
        observed.last_frame_window_hash = Some("baseline-target".to_string());
        observed.last_frame_route = Some("wgc-d3d11");
        observed.last_frame_composed_100ns = Some(123);
        observed.last_frame_observed_at = Some(Instant::now());
        observed.last_frame_identity = seeded_frame.identity;
        runtime.store_session(observed).unwrap();
        let snapshot = runtime.run_tool("observe.snapshot", &json!({
            "sessionId": session_id, "includeFrameDiff": true,
            "windowHandleHash": "nonexistent-frame-target",
        }));
        assert_eq!(snapshot["ok"], json!(false));
        assert_eq!(snapshot["error"]["code"], json!("target_not_found"));
        assert_eq!(snapshot["data"]["frameObservation"]["observationCompleted"], json!(false));
        assert_eq!(snapshot["evidence"]["frameObservation"], snapshot["data"]["frameObservation"]);
        assert_eq!(snapshot["evidence"]["frameObservation"]["error"]["code"], "target_not_found");
        assert_eq!(snapshot["evidence"]["dispatched"], false);
        assert_eq!(snapshot["data"]["budgetUsage"]["screenshotsStarted"], json!(1));
        assert_eq!(snapshot["data"]["frameObservation"]["baselineReset"], json!(false));
        let retained = runtime.live_session(session_id).unwrap();
        assert_eq!(retained.last_frame_hash.as_deref(), Some("baseline-hash"));
        assert_eq!(retained.last_frame_window_hash.as_deref(), Some("baseline-target"));
        assert_eq!(retained.last_frame_route, Some("wgc-d3d11"));
        assert_eq!(retained.last_frame_composed_100ns, Some(123));
        assert!(retained.last_frame_observed_at > seeded_frame.observed_at.into());
        assert_eq!(retained.last_frame_identity, seeded_frame.identity);
        let deltas = snapshot["data"]["deltaEvents"].as_array().unwrap();
        let frame_event = deltas.iter().find(|event| event["type"] == "frame_capture_failed").unwrap();
        assert!(frame_event["seq"].is_u64());

        let events = runtime.run_tool("observe.events", &json!({"sessionId": session_id, "limit": 100}));
        assert_eq!(events["ok"], json!(true));
        assert!(events["data"]["events"].as_array().unwrap().contains(frame_event));
        let summary = crate::result::apply_evidence_level(events, Some("summary"), None);
        let receipt = &summary["evidence"]["frameReceipts"][frame_event["seq"].to_string()];
        assert_eq!(receipt["type"], "frame_capture_failed");
        assert_eq!(receipt["error"], frame_event["error"]);
        assert_eq!(receipt["observationStatus"], "unavailable");
        assert_eq!(receipt["windowHandleHash"], "nonexistent-frame-target");
        for view in [&snapshot["data"]["frameObservation"], frame_event, receipt, &snapshot["evidence"], &snapshot["data"]] {
            assert_eq!(view.get("dispatched"), Some(&json!(false)));
            assert_eq!(view["verified"], false);
            assert_eq!(view.get("visualChangeObserved"), Some(&Value::Null));
            assert_eq!(view["visualTargetIdentityPhase"], "before_baseline");
            assert_eq!(view["visualTargetIdentityScope"], "top_level_hwnd_thread_process");
            assert_eq!(view["visualTargetIdentityMatched"], Value::Null);
            assert_eq!(view["captureAttempted"], false);
        }
        let cached = runtime.run_tool("observe.snapshot", &json!({"sessionId": session_id}));
        assert_eq!(cached["ok"], json!(true));
        assert_eq!(cached["data"]["budgetUsage"]["screenshotsStarted"], json!(1));
        for budget in [&start["data"]["budget"], &snapshot["data"]["budgetUsage"], &cached["data"]["budgetUsage"]] {
            assert_eq!(budget["captureAttempts"], 0);
            assert_eq!(budget["captureAttemptsUnknown"], 0);
        }
    }

    #[test]
    fn requested_frame_rejects_invalid_or_inapplicable_wake_before_refresh() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        runtime.store_session(session()).unwrap();
        for (strategy, include_frame) in [
            (json!("background_wake"), false), (json!("restore"), true),
            (json!(" background_wake"), true), (Value::Null, true), (json!(true), true),
        ] {
            let failed = runtime.run_tool("observe.snapshot", &json!({
                "sessionId": "test", "windowHandleHash": "nonexistent-frame-target", "refresh": true,
                "minimizedStrategy": strategy, "includeFrameDiff": include_frame,
            }));
            assert_eq!(failed["error"]["code"], "validation_failed");
            let evidence = &failed["evidence"];
            assert_eq!(evidence["inputPath"], "$.minimizedStrategy");
            for key in ["windowRefreshApplied", "nativeEventBufferDrained", "captureAttempted",
                "minimizedWakeAttempted", "minimizedWakeApplied", "dispatched", "verified"] {
                assert_eq!(evidence[key], false, "{key}");
            }
            assert_eq!(evidence.get("visualChangeObserved"), Some(&Value::Null));
        }
        let cached = runtime.run_tool("observe.snapshot", &json!({
            "sessionId": "test", "minimizedStrategy": "report_only",
        }));
        assert_eq!(cached["evidence"]["cacheOnly"], true);
        assert_eq!(cached["data"]["eventCursor"], 0);
        assert_eq!(cached["data"]["budgetUsage"]["screenshotsStarted"], 0);
    }

    #[cfg(windows)]
    #[test]
    fn requested_frame_wake_is_scoped_to_one_sample_and_preserved_in_failure_receipts() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let mut observed = session();
        observed.hints.insert("windowHandleHash".to_string(), json!("nonexistent-frame-target"));
        runtime.store_session(observed).unwrap();
        for expected in ["background_wake", "report_only"] {
            let mut args = json!({ "sessionId": "test", "includeFrameDiff": true });
            if expected == "background_wake" {
                args["minimizedStrategy"] = json!(expected);
            }
            let snapshot = runtime.run_tool("observe.snapshot", &args);
            assert_eq!(snapshot["error"]["code"], "target_not_found");
            let frame = &snapshot["evidence"]["frameObservation"];
            assert_eq!(frame["minimizedStrategy"], expected);
            assert_eq!(frame["minimizedWakeAttempted"], false);
            assert_eq!(frame["minimizedWakeApplied"], false);
            assert_eq!(frame["verified"], false);
            let seq = snapshot["data"]["eventCursor"].as_u64().unwrap() - 1;
            let page = runtime.run_tool("observe.events", &json!({ "sessionId": "test", "cursor": seq }));
            let receipt = &page["evidence"]["frameReceipts"][seq.to_string()];
            assert_eq!(receipt["minimizedStrategy"], expected);
            assert_eq!(receipt["minimizedWakeApplied"], false);
        }
    }

    #[test]
    fn requested_frame_requires_an_explicit_or_session_window_selector() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let start = runtime.run_tool("observe.start", &json!({"includeWindowSummary": false}));
        let session_id = start["data"]["sessionId"].as_str().unwrap();
        let snapshot = runtime.run_tool("observe.snapshot", &json!({
            "sessionId": session_id, "includeFrameDiff": true,
        }));
        assert_eq!(snapshot["error"]["code"], json!("validation_failed"));
        assert_eq!(runtime.live_session(session_id).unwrap().screenshots_started, 0);
    }

    #[cfg(windows)]
    #[test]
    fn frame_wait_region_rejects_invalid_geometry_before_capture() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for (region, path) in [
            (json!({"left":0,"top":0,"width":0,"height":1}), "$.query.region.width"),
            (json!({"left":0,"top":0.5,"width":1,"height":1}), "$.query.region.top"),
            (json!({"left":u32::MAX,"top":0,"width":1,"height":1}), "$.query.region"),
            (json!({"left":0,"top":u32::MAX,"width":1,"height":1}), "$.query.region"),
        ] {
            let result = runtime.run_tool("observe.waitFor", &json!({
                "condition":"frame_changed", "windowHandleHash":"fixture", "evidenceLevel":"debug",
                "query":{"region":region, "minimizedStrategy":"background_wake"}
            }));
            assert_eq!(result["error"]["code"], "validation_failed");
            let ev = &result["evidence"];
            assert_eq!(ev["inputPath"], path);
            for key in ["captureAttempted", "minimizedWakeAttempted", "conditionVerified", "observationCompleted"] {
                assert_eq!(ev[key], false, "{key} {result:?}");
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn frame_wait_region_uses_local_ratio_and_full_frame_bounds_across_resizes() {
        let region = screenshot::CaptureRegion { left: 1, top: 1, width: 2, height: 2 };
        let mut baseline = wake_frame();
        baseline.width = 3;
        baseline.height = 3;
        baseline.rgba = vec![0; 36];
        baseline.rgba[0] = 255;
        let (mut wait, start) = FrameWait::begin(&baseline, Some(region)).unwrap();
        assert_eq!(start["frameRegion"], json!(region));
        assert_eq!(start["observationCompleted"], false);
        assert_eq!(start["visualChangeObservedDuringWait"], Value::Null);
        let mut current = baseline.clone();
        current.width = 5;
        current.rgba = vec![255; 60];
        for i in [6, 7, 11, 12] {
            current.rgba[i * 4..i * 4 + 3].fill(0);
        }
        let (matched, unchanged) = wait.compare(&current, 0.25, 16, Some(&start)).unwrap();
        assert!(!matched);
        assert_eq!(unchanged["resized"], true);
        assert_eq!(unchanged["visualChangeObserved"], false);
        assert_eq!(unchanged["diff"]["sampledPixels"], 4);
        assert_eq!(unchanged["diff"]["meanAbsDiff"], 0.0);
        assert!(unchanged["diff"].get("changedBounds").is_none());
        current.rgba[12 * 4 + 2] = 16;
        let (matched, report) = wait.compare(&current, 0.25, 16, Some(&unchanged)).unwrap();
        assert!(matched);
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        let result = runtime.wait_for_matched(&tool, now_ms(), "frame_changed", 2, Instant::now(), report);
        for view in [&result["data"], &result["evidence"]] {
            assert_eq!(view["frameRegion"], json!(region));
            assert_eq!(view["beforeCapture"]["captureFrameByteCount"], 36);
            assert_eq!(view["afterCapture"]["captureFrameByteCount"], 60);
            assert_eq!(view["diff"]["changedRatio"], 0.25);
            assert_eq!(view["diff"]["changedBounds"], json!({"left":2,"top":2,"width":1,"height":1}));
            assert_eq!(view["conditionVerified"], true);
            assert_eq!(view["verified"], false);
        }
    }

    #[cfg(windows)]
    #[test]
    fn frame_wait_region_checks_fit_only_on_comparable_frames_and_retains_history() {
        let region = screenshot::CaptureRegion { left: 1, top: 0, width: 2, height: 1 };
        let small = wake_frame();
        let err = FrameWait::begin(&small, Some(region)).err().unwrap();
        assert_eq!(err.code, "validation_failed");
        assert_eq!(err.payload["inputPath"], "$.query.region");
        assert_eq!(err.payload["beforeCapture"]["captureFrameDimensions"]["width"], 1);
        assert_eq!(err.payload["observationCompleted"], false);
        let mut baseline = small.clone();
        baseline.route = "wgc-d3d11";
        baseline.wgc_observation.composed_100ns = Some(200);
        baseline.width = 3;
        baseline.rgba = vec![255; 12];
        let (mut wait, start) = FrameWait::begin(&baseline, Some(region)).unwrap();
        let mut sample = baseline.clone();
        sample.rgba[4] = 0;
        let (matched, prior) = wait.compare(&sample, 1.0, 16, Some(&start)).unwrap();
        assert!(!matched);
        let mut current = small;
        let (_, other_route) = wait.compare(&current, 1.0, 16, Some(&prior)).unwrap();
        assert_eq!(other_route["comparisonSkippedReason"], "capture_route_changed");
        current.route = baseline.route;
        current.wgc_observation.composed_100ns = Some(199);
        let (_, stale) = wait.compare(&current, 1.0, 16, Some(&other_route)).unwrap();
        assert_eq!(stale["comparisonSkippedReason"], "older_wgc_composition");
        assert_eq!(stale["frameRegion"], json!(region));
        current.wgc_observation.composed_100ns = Some(201);
        let err = wait.compare(&current, 1.0, 16, Some(&stale)).unwrap_err();
        assert_eq!(err.code, "validation_failed");
        let ev = err.payload;
        assert_eq!(ev["degradedReason"], "capture_region_out_of_bounds");
        assert_eq!(ev["frameRegion"], json!(region));
        assert_eq!(ev["resized"], true);
        assert_eq!(ev["afterCapture"]["captureFrameDimensions"]["width"], 1);
        assert_eq!(ev["observationCompleted"], false);
        assert_eq!(ev["visualChangeObserved"], Value::Null);
        assert_eq!(ev["visualChangeObservedDuringWait"], true);
        assert_eq!(ev["routeMismatchCount"], 1);
        assert_eq!(ev["olderCompositionCount"], 1);
        sample.wgc_observation.composed_100ns = Some(202);
        sample.rgba.pop();
        assert_eq!(wait.compare(&sample, 1.0, 16, None).unwrap_err().code, "provider_unavailable");
    }

    #[cfg(windows)]
    #[test]
    fn frame_wait_early_rejections_do_not_dispatch_or_claim_observation() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for arguments in [
            json!({ "condition": "frame_changed", "evidenceLevel": "debug" }),
            json!({
                "condition": " frame_changed ", "sessionId": "unsupported-frame-wait",
                "windowHandleHash": "not-a-window", "evidenceLevel": "debug",
            }),
            json!({
                "condition": "frame_changed", "windowHandleHash": "not-a-window",
                "query": { "minimizedStrategy": "unsupported" }, "evidenceLevel": "debug",
            }),
        ] {
            let result = runtime.run_tool("observe.waitFor", &arguments);
            assert_eq!(result["error"]["code"], json!("validation_failed"), "{result:?}");
            let evidence = &result["evidence"];
            for key in ["dispatched", "observationCompleted", "matched", "conditionVerified", "verified"] {
                assert_eq!(evidence[key], json!(false), "{arguments}: {key}");
            }
            assert_eq!(evidence.get("visualChangeObserved"), Some(&Value::Null));
            assert_eq!(evidence.get("visualChangeObservedDuringWait"), Some(&Value::Null));
            for key in ["beforeCapture", "afterCapture", "lastObservation"] {
                assert!(evidence.get(key).is_none(), "{arguments}: {key}");
            }
        }
    }

    #[cfg(windows)]
    fn wake_frame() -> screenshot::InMemoryFrame {
        screenshot::InMemoryFrame {
            route: "test-frame", degraded_reason: None, wgc_error: None,
            wgc_runtime_lifetime: None, wgc_cleanup: None,
            width: 1, height: 1, left: 0, top: 0, rgba: vec![255; 4], all_black: false,
            session_observation: window::SessionObservation {
                foreground_preserved: Some(true), cursor_preserved: Some(true),
            },
            window_minimized_before: Some(true), window_minimized_after: Some(false),
            minimized_strategy: screenshot::MinimizedStrategy::BackgroundWake,
            window_wake: Some(window::BackgroundWakeOutcome {
                identity_phase: crate::providers::window::WakeIdentityPhase::Readback, identity_matched: Some(true),
                was_minimized: true, still_minimized: false,
                foreground_preserved: Some(true), cursor_preserved: Some(true), applied: true, z_order_lowered: true,
                z_order_at_bottom: Some(true), z_order_above_shell: Some(false), settled_z_order: (None, None), error: None,
            }),
            print_window_source_dimensions: None, print_window_worker: None, frame_byte_budget: None,
            capture_cursor: false, wgc_observation: Default::default(),
        }
    }

    #[cfg(windows)]
    #[test]
    fn visual_wait_keeps_only_the_latest_completed_read_across_skips_and_failure() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        let first = json!({"observationCompleted":true, "observationStatus":"found", "score":0.75});
        let first = retain_visual_wait_observation(None, Ok(first.as_object().unwrap().clone())).unwrap();
        let mut wait = screenshot::VisualWait::default();
        let mut frame = wake_frame();
        frame.route = "wgc-d3d11";
        frame.wgc_observation.composed_100ns = Some(200);
        wait.check_frame(&frame).unwrap();
        frame.wgc_observation.composed_100ns = Some(100);
        let stale = wait.check_frame(&frame).unwrap_err();
        let mut prior = first;
        for (index, status) in ["found", "not_found"].into_iter().enumerate() {
            let mut summary = json!({
                "route":"winrt-ocr", "captureRoute":"print-window", "observationStatus":status,
                "wgcCleanup":{"apiAcknowledged":true,"resourceReleaseVerified":false},
                "printWindowSourceDimensions":{"width":360,"height":220}, "printWindowResampled":true,
                "foregroundPreserved":true, "cursorPreserved":false, "matchCount":1-index,
                "ocrRegion":{"left":1, "top":2, "width":50, "height":50},
            });
            if status == "not_found" {
                summary["totalLines"] = json!(3);
            }
            let mut read = summary.as_object().unwrap().clone();
            read.insert("observationCompleted".into(), json!(true));
            let outcome = if status == "found" {
                read.insert("target".into(), json!({"targetId":"old", "text":"previous"}));
                Ok(read)
            } else {
                read.insert("recognizedLines".into(), json!(["previous"]));
                Err(crate::providers::ProviderError::new("target_not_found", "missing", read))
            };
            let sample = retain_visual_wait_observation(Some(&prior), outcome);
            let condition = if status == "found" { "text_absent" } else { "text_present" };
            let (matched, completed) = evaluate_presence_observation(condition, sample).unwrap();
            assert!(!matched);
            assert!(!completed.contains_key("lastCompletedVisualObservation"));
            prior = completed;
            for _ in 0..2 {
                let sample = retain_visual_wait_observation(Some(&prior), Err(stale.clone()));
                let (matched, skipped) = evaluate_presence_observation(condition, sample).unwrap();
                assert!(!matched);
                let mut evidence = JsonObject::new();
                copy_observation_evidence(&skipped, &mut evidence);
                assert_eq!(evidence["lastCompletedVisualObservation"], summary);
                assert_eq!(evidence["latestVisualObservation"]["observationStatus"], "stale_observation");
                assert_eq!(evidence["observationCompleted"], false);
                prior = skipped;
            }
            let err = crate::providers::ProviderError::new("provider_unavailable", "capture failed", JsonObject::new());
            let err = retain_visual_wait_observation(Some(&prior), Err(err)).unwrap_err();
            let result = runtime.wait_for_provider_failure(&tool, now_ms(), err, 5, Instant::now(), Some(prior.clone()));
            let evidence = &result["evidence"];
            assert_eq!(evidence["lastCompletedVisualObservation"], summary);
            assert_eq!(evidence["latestVisualObservation"]["error"]["code"], "provider_unavailable");
            assert_eq!(evidence["olderCompositionCount"], (index + 1) * 2);
            assert_eq!(evidence["conditionVerified"], false);
            assert_eq!(evidence["verified"], false);
            assert_eq!(evidence["dispatched"], false);
        }
    }

    #[cfg(windows)]
    #[test]
    fn visual_wait_skips_older_frames_before_recognition_for_presence_and_absence() {
        let mut wait = screenshot::VisualWait::default();
        let mut frame = wake_frame();
        frame.route = "wgc-d3d11";
        frame.wgc_observation.composed_100ns = Some(200);
        wait.check_frame(&frame).unwrap();
        let first = retain_visual_wait_observation(None, Ok(frame.capture_evidence())).unwrap();
        frame.window_wake = None;
        frame.window_minimized_before = Some(false);
        frame.wgc_observation.composed_100ns = None;
        wait.check_frame(&frame).unwrap();
        frame.route = "print-window";
        frame.wgc_observation.composed_100ns = Some(500);
        wait.check_frame(&frame).unwrap();
        frame.route = "wgc-d3d11";
        frame.session_observation.cursor_preserved = Some(false);
        let mut last = first;
        for (index, stamp) in [100, 150].into_iter().enumerate() {
            frame.wgc_observation.composed_100ns = Some(stamp);
            let stale = wait.check_frame(&frame).unwrap_err();
            let sample = retain_visual_wait_observation(Some(&last), Err(stale));
            for condition in ["text_present", "text_absent", "image_present", "image_absent"] {
                let (matched, report) = evaluate_presence_observation(condition, sample.clone()).unwrap();
                assert!(!matched);
                assert_eq!(report["observationCompleted"], false);
                assert_eq!(report["captureOutputDelivered"], false);
                assert_eq!(report["captureRoute"], "wgc-d3d11");
                assert_eq!(report["discardedReason"], "older_wgc_composition");
                assert_eq!(report["olderCompositionCount"], index + 1);
                assert_eq!(report["cursorPreserved"], false);
                assert_eq!(report["minimizedWakeAttempted"], true);
            }
            assert!(evaluate_presence_observation("uia_absent", sample.clone()).is_err());
            last = sample.unwrap_err().payload;
        }
        frame.session_observation.cursor_preserved = Some(true);
        frame.wgc_observation.composed_100ns = Some(201);
        wait.check_frame(&frame).unwrap();
        let sample = retain_visual_wait_observation(Some(&last), Ok(frame.capture_evidence()));
        let (matched, report) = evaluate_presence_observation("image_present", sample).unwrap();
        assert!(matched);
        assert_eq!(report["olderCompositionCount"], 2);
        assert_eq!(report["cursorPreserved"], false);
        assert!(!report.contains_key("discardedReason"));
    }

    #[cfg(windows)]
    #[test]
    fn frame_wait_keeps_intermediate_cursor_failures_after_recovery_and_capture_failure() {
        let mut baseline = wake_frame();
        baseline.route = "wgc-d3d11";
        baseline.wgc_observation.cursor_setting = Some(Ok(()));
        let mut sample = baseline.clone();
        sample.window_wake = None;
        sample.window_minimized_before = Some(false);
        sample.wgc_observation.cursor_setting = Some(Err("intermediate".into()));
        let (mut frames, _) = FrameWait::begin(&baseline, None).unwrap();
        let (changed, prior) = frames.compare(&sample, 0.01, 16, None).unwrap();
        assert!(!changed);
        sample.wgc_observation.cursor_setting = Some(Ok(()));
        sample.rgba[0] = 0;
        let (changed, recovered) = frames.compare(&sample, 0.01, 16, Some(&prior)).unwrap();
        assert!(changed);
        let mut evidence = JsonObject::new();
        copy_observation_evidence(&recovered, &mut evidence);
        assert_eq!(evidence["wgcCursorSettingAcknowledged"], json!(true));
        assert!(!evidence.contains_key("wgcCursorSettingError"));
        assert_eq!(evidence["wgcCursorSettingFailureCount"], json!(1));
        assert_eq!(evidence["lastWgcCursorSettingError"], json!("intermediate"));
        assert_eq!(evidence["visualChangeObserved"], json!(true));
        assert_eq!(evidence["verified"], json!(false));
        let failure = json!({"wgcCursorSettingAcknowledged":false, "wgcCursorSettingError":"final"});
        let err = frame_wait_capture_failure(
            crate::providers::ProviderError::new("provider_unavailable", "sample", failure.as_object().unwrap().clone()),
            Some(&baseline.capture_evidence()), Some(&prior),
        );
        assert_eq!(err.payload["wgcCursorSettingFailureCount"], json!(2));
        assert_eq!(err.payload["lastWgcCursorSettingError"], json!("final"));
        assert_eq!(err.payload["visualChangeObserved"], Value::Null);
    }

    #[cfg(windows)]
    #[test]
    fn frame_wait_skips_older_wgc_pixels_and_resizes_until_a_valid_sample() {
        let mut baseline = wake_frame();
        baseline.route = "wgc-d3d11";
        baseline.wgc_observation.composed_100ns = Some(100);
        let mut sample = baseline.clone();
        sample.wgc_observation.composed_100ns = Some(99);
        sample.session_observation.cursor_preserved = Some(false);
        let (mut frames, _) = FrameWait::begin(&baseline, None).unwrap();
        let mut prior = None;
        for width in [1, 2] {
            sample.width = width;
            sample.rgba = vec![0; 4 * width as usize];
            let (matched, report) = frames.compare(&sample, 0.01, 16, prior.as_ref()).unwrap();
            assert!(!matched);
            assert_eq!(report["comparisonSkippedReason"], "older_wgc_composition");
            assert_eq!(report["olderCompositionCount"], width);
            assert!(!report.contains_key("routeMismatchCount"));
            for key in ["resized", "diff", "visualChangeObserved", "visualChangeObservedDuringWait"] {
                assert_eq!(report[key], Value::Null);
            }
            prior = Some(report);
        }
        let err = frame_wait_capture_failure(
            crate::providers::ProviderError::unavailable("Failed after skip"),
            Some(&baseline.capture_evidence()), prior.as_ref(),
        );
        assert_eq!(err.payload["olderCompositionCount"], 2);
        sample.wgc_observation.composed_100ns = Some(101);
        sample.session_observation.cursor_preserved = Some(true);
        let (matched, report) = frames.compare(&sample, 0.01, 16, prior.as_ref()).unwrap();
        assert!(matched);
        let mut evidence = JsonObject::new();
        copy_observation_evidence(&report, &mut evidence);
        assert_eq!(evidence["olderCompositionCount"], 2);
        assert!(!evidence.contains_key("comparisonSkippedReason"));
        assert_eq!(evidence["cursorPreserved"], false);
        assert_eq!(evidence["visualChangeObserved"], true);
        assert_eq!(evidence["verified"], false);
    }

    #[cfg(windows)]
    #[test]
    fn frame_wait_rejects_out_of_order_changes_after_a_newer_unchanged_frame() {
        let mut baseline = wake_frame();
        baseline.route = "wgc-d3d11";
        baseline.wgc_observation.composed_100ns = Some(100);
        let mut sample = baseline.clone();
        sample.window_wake = None;
        sample.window_minimized_before = Some(false);
        let mut prior = None;
        let (mut frames, _) = FrameWait::begin(&baseline, None).unwrap();
        for (route, stamp, width, changed) in [
            ("wgc-d3d11", Some(300), 1, false),
            ("print-window", Some(500), 1, true),
            ("wgc-d3d11", None, 1, false),
            ("wgc-d3d11", Some(200), 1, true),
            ("wgc-d3d11", Some(250), 2, true),
        ] {
            sample.route = route;
            sample.wgc_observation.composed_100ns = stamp;
            sample.width = width;
            sample.rgba = vec![if changed { 64 } else { 255 }; 4 * width as usize];
            sample.session_observation.cursor_preserved = Some(stamp != Some(200));
            let (matched, report) = frames.compare(&sample, 0.01, 16, prior.as_ref()).unwrap();
            assert!(!matched, "unexpected match at {stamp:?}");
            if matches!(stamp, Some(200 | 250)) {
                assert_eq!(report["comparisonSkippedReason"], "older_wgc_composition");
                assert_eq!(report["olderCompositionCount"], width);
                assert_eq!(report["visualChangeObserved"], Value::Null);
                assert_eq!(report["visualChangeObservedDuringWait"], false);
            }
            prior = Some(report);
        }
        sample.wgc_observation.composed_100ns = Some(301);
        let (matched, report) = frames.compare(&sample, 0.01, 16, prior.as_ref()).unwrap();
        assert!(matched);
        assert_eq!(report["resized"], true);
        assert_eq!(report["olderCompositionCount"], 2);
        assert_eq!(report["routeMismatchCount"], 1);
        assert_eq!(report["minimizedWakeApplied"], true);
        assert_eq!(report["cursorPreserved"], false);
        assert_eq!(report["backgroundSafe"], false);
        assert_eq!(report["visualChangeObservedDuringWait"], true);
        assert_eq!(report["dispatched"], false);
        assert_eq!(report["verified"], false);
    }

    #[cfg(windows)]
    #[test]
    fn visual_wait_retains_intermediate_wgc_errors_across_recovery_and_failure() {
        let first = json!({"captureRoute":"wgc-d3d11", "wgcError":null});
        let mut prior = retain_visual_wait_observation(None, Ok(first.as_object().unwrap().clone())).unwrap();
        assert_eq!(prior["wgcErrorCount"], 0);
        assert!(!prior.contains_key("lastWgcError"));
        for reason in ["native timeout", "black frame"] {
            let fallback = json!({"captureRoute":"print-window", "wgcError":reason});
            prior = retain_visual_wait_observation(Some(&prior), Ok(fallback.as_object().unwrap().clone())).unwrap();
        }
        let recovered = retain_visual_wait_observation(Some(&prior), Ok(first.as_object().unwrap().clone())).unwrap();
        let mut evidence = JsonObject::new();
        copy_observation_evidence(&recovered, &mut evidence);
        assert_eq!(evidence["wgcErrorCount"], 2);
        assert_eq!(evidence["lastWgcError"], "black frame");
        assert_eq!(evidence["wgcError"], Value::Null);
        assert_eq!(evidence["latestVisualObservation"]["captureRoute"], "wgc-d3d11");
        assert_eq!(evidence["visualChangeObserved"], Value::Null);
        let err = crate::providers::ProviderError::new("provider_unavailable", "no capture", JsonObject::new());
        let err = retain_visual_wait_observation(Some(&recovered), Err(err)).unwrap_err();
        assert_eq!(err.payload["wgcErrorCount"], 2);
        assert_eq!(err.payload["lastWgcError"], "black frame");
        assert!(!err.payload.contains_key("wgcError"));
    }

    #[cfg(windows)]
    #[test]
    fn frame_wait_counts_older_compositions_across_route_mismatches() {
        let mut baseline = wake_frame();
        baseline.route = "print-window";
        let mut sample = baseline.clone();
        sample.route = "wgc-d3d11";
        sample.wgc_observation.composed_100ns = Some(300);
        let (mut frames, _) = FrameWait::begin(&baseline, None).unwrap();
        let (matched, first) = frames.compare(&sample, 0.01, 16, None).unwrap();
        assert!(!matched);
        assert_eq!(first["routeMismatchCount"], 1);
        assert!(!first.contains_key("olderCompositionCount"));
        assert_eq!(first["comparisonSkippedReason"], "capture_route_changed");

        sample.wgc_observation.composed_100ns = Some(200);
        sample.session_observation.cursor_preserved = Some(false);
        sample.rgba[0] = 0;
        let (matched, second) = frames.compare(&sample, 0.01, 16, Some(&first)).unwrap();
        assert!(!matched);
        assert_eq!(second["routeMismatchCount"], 2);
        assert_eq!(second["olderCompositionCount"], 1);
        assert_eq!(second["comparisonSkippedReason"], "capture_route_changed");
        assert_eq!(second["visualChangeObserved"], Value::Null);
        assert_eq!(second["diff"], Value::Null);
        assert_eq!(second["visualChangeObservedDuringWait"], Value::Null);
        assert_eq!(second["dispatched"], false);
        assert_eq!(second["verified"], false);

        sample.route = baseline.route;
        sample.session_observation.cursor_preserved = Some(true);
        let (matched, recovered) = frames.compare(&sample, 0.01, 16, Some(&second)).unwrap();
        assert!(matched);
        assert_eq!(recovered["beforeCapture"]["route"], "print-window");
        assert_eq!(recovered["afterCapture"]["route"], "print-window");
        assert_eq!(recovered["diff"]["changedPixels"], 1);
        assert_eq!(recovered["routeMismatchCount"], 2);
        assert_eq!(recovered["olderCompositionCount"], 1);
        assert_eq!(recovered["cursorPreserved"], false);
        assert_eq!(recovered["foregroundPreserved"], true);
        assert_eq!(recovered["visualChangeObservedDuringWait"], true);
        assert_eq!(recovered["verified"], false);
    }

    #[cfg(windows)]
    #[test]
    fn frame_wait_skips_other_routes_and_resumes_against_the_original_baseline() {
        let mut baseline = wake_frame();
        baseline.route = "wgc-d3d11";
        let mut current = baseline.clone();
        current.route = "print-window";
        current.degraded_reason = Some("wgc_unavailable");
        current.window_minimized_before = Some(false);
        current.window_wake = None;
        current.session_observation.cursor_preserved = Some(false);
        let (mut frames, _) = FrameWait::begin(&baseline, None).unwrap();
        let mut prior = None;
        for (i, width) in [1, 2].into_iter().enumerate() {
            current.wgc_error = Some(format!("timeout {width}"));
            current.width = width;
            current.rgba = vec![64; 4 * width as usize];
            let (matched, report) = frames.compare(&current, 0.01, 16, prior.as_ref()).unwrap();
            assert!(!matched);
            let mut evidence = JsonObject::new();
            copy_observation_evidence(&report, &mut evidence);
            for view in [&report, &evidence] {
                assert_eq!(view["routeMismatchCount"], json!(i + 1));
                assert_eq!(view["comparisonSkippedReason"], json!("capture_route_changed"));
                assert_eq!(view["observationStatus"], json!("comparison_skipped"));
                assert_eq!(view["beforeCapture"]["route"], json!("wgc-d3d11"));
                assert_eq!(view["afterCapture"]["route"], json!("print-window"));
                assert_eq!(view["degradedReason"], json!("wgc_unavailable"));
                for key in ["verified", "observationCompleted", "dispatched", "backgroundSafe"] {
                    assert_eq!(view[key], json!(false), "{key}");
                }
                assert_eq!(view["visualChangeObserved"], Value::Null);
                assert_eq!(view["visualChangeObservedDuringWait"], Value::Null);
                assert_eq!(view["resized"], Value::Null);
            }
            assert_eq!(report["diff"], Value::Null);
            prior = Some(report);
        }
        let err = frame_wait_capture_failure(
            crate::providers::ProviderError::new("provider_unavailable", "sample", JsonObject::new()),
            Some(&baseline.capture_evidence()), prior.as_ref(),
        );
        assert_eq!(err.payload["routeMismatchCount"], json!(2));
        assert_eq!(err.payload["wgcErrorCount"], 2);
        assert_eq!(err.payload["lastWgcError"], "timeout 2");
        current.route = baseline.route;
        current.wgc_error = None;
        current.width = 1;
        current.rgba.truncate(4);
        current.degraded_reason = None;
        current.session_observation.cursor_preserved = Some(true);
        let (matched, report) = frames.compare(&current, 0.01, 16, prior.as_ref()).unwrap();
        assert!(matched);
        assert_eq!(report["diff"]["changedPixels"], json!(1));
        assert_eq!(report["routeMismatchCount"], json!(2));
        assert_eq!(report["wgcErrorCount"], 2);
        assert_eq!(report["lastWgcError"], "timeout 2");
        assert_eq!(report["wgcError"], Value::Null);
        assert!(!report.contains_key("comparisonSkippedReason"));
        assert_eq!(report["minimizedWakeApplied"], json!(true));
        assert_eq!(report["cursorPreserved"], json!(false));
        assert_eq!(report["backgroundSafe"], json!(false));
        assert_eq!(report["verified"], json!(false));
    }

    #[cfg(windows)]
    #[test]
    fn frame_wait_retains_baseline_wake_and_sampled_endpoints() {
        let mut baseline = wake_frame();
        let wake = baseline.window_wake.as_mut().unwrap();
        wake.identity_phase = window::WakeIdentityPhase::AfterSettle;
        wake.settled_z_order = (Some(false), Some(true));
        let mut current = baseline.clone();
        current.window_minimized_before = Some(false);
        current.window_wake = None;
        let (mut frames, _) = FrameWait::begin(&baseline, None).unwrap();
        let (changed, report) = frames.compare(&current, 0.01, 16, None).unwrap();
        assert!(!changed);
        assert_eq!(report["windowMinimizedBefore"], json!(true));
        assert_eq!(report["windowMinimizedAfter"], json!(false));
        assert_eq!(report["windowStateChanged"], json!(true));
        assert_eq!(report["windowStateChangeObserved"], json!(true));
        for key in [
            "minimizedWakeAttempted", "minimizedWakeApplied", "wokeFromMinimized", "zOrderLowered",
        ] {
            assert_eq!(report[key], json!(true), "{key}");
            assert_eq!(report["beforeCapture"][key], json!(true), "{key}");
        }
        assert_eq!(report["afterCapture"]["minimizedWakeAttempted"], json!(false));
        assert_eq!(report["afterCapture"]["minimizedWakeApplied"], json!(false));
        assert_eq!(report["afterCapture"]["windowMinimizedBefore"], json!(false));
        assert_eq!(report["afterCapture"]["windowStateChanged"], json!(false));
        assert_eq!(report["wakeZOrderAtBottom"], json!(true));
        assert_eq!(report["wakeSettledZOrder"]["boundary"], "immediate_shell_predecessor");
        assert_eq!(report["wakeSettledMinimized"], false);
        assert_eq!(report["backgroundSafe"], json!(true));
        assert_eq!(report["dispatched"], json!(false));
        assert_eq!(report["verified"], json!(false));
    }

    #[cfg(windows)]
    #[test]
    fn frame_wait_preserves_false_and_unknown_baseline_session_samples() {
        let current = screenshot::InMemoryFrame {
            route: "test-frame", degraded_reason: None, wgc_error: None,
            wgc_runtime_lifetime: None, wgc_cleanup: None,
            width: 1, height: 1, left: 0, top: 0, rgba: vec![255; 4], all_black: false,
            session_observation: window::SessionObservation {
                foreground_preserved: Some(true), cursor_preserved: Some(true),
            },
            window_minimized_before: Some(false), window_minimized_after: Some(false),
            minimized_strategy: screenshot::MinimizedStrategy::ReportOnly, window_wake: None,
            print_window_source_dimensions: None, print_window_worker: None, frame_byte_budget: None,
            capture_cursor: false, wgc_observation: Default::default(),
        };
        for (foreground, cursor) in [
            (None, Some(true)), (Some(false), Some(true)),
            (Some(true), None), (Some(true), Some(false)),
        ] {
            let mut baseline = current.clone();
            baseline.session_observation = window::SessionObservation {
                foreground_preserved: foreground, cursor_preserved: cursor,
            };
            let (mut frames, _) = FrameWait::begin(&baseline, None).unwrap();
            let (changed, report) = frames.compare(&current, 0.01, 16, None).unwrap();
            assert!(!changed);
            assert_eq!(report["foregroundPreserved"], json!(foreground));
            assert_eq!(report["cursorPreserved"], json!(cursor));
            assert_eq!(report["backgroundSafe"], json!(false));
            assert_eq!(report["beforeCapture"]["foregroundPreserved"], json!(foreground));
            assert_eq!(report["beforeCapture"]["cursorPreserved"], json!(cursor));
            assert_eq!(report["afterCapture"]["foregroundPreserved"], json!(true));
            assert_eq!(report["afterCapture"]["cursorPreserved"], json!(true));
            assert_eq!(report["dispatched"], json!(false));
            assert_eq!(report["verified"], json!(false));
        }
    }

    #[cfg(windows)]
    #[test]
    fn frame_wait_sequence_keeps_intermediate_state_and_session_observations() {
        let baseline = json!({
            "windowMinimizedBefore": false, "windowMinimizedAfter": false,
            "windowStateChanged": false, "minimizedWakeAttempted": false,
            "minimizedWakeApplied": false, "wokeFromMinimized": false,
            "foregroundPreserved": true, "cursorPreserved": true, "backgroundSafe": true,
        }).as_object().cloned().unwrap();
        for (foreground, cursor) in [
            (None, Some(true)), (Some(false), Some(true)),
            (Some(true), None), (Some(true), Some(false)),
        ] {
            let middle = json!({
                "windowMinimizedBefore": true, "windowMinimizedAfter": false,
                "windowStateChanged": true, "minimizedWakeAttempted": true,
                "minimizedWakeApplied": true, "wokeFromMinimized": true,
                "zOrderLowered": true, "wakeZOrderAtBottom": true, "wakeForegroundPreserved": true,
                "foregroundPreserved": foreground, "cursorPreserved": cursor, "backgroundSafe": false,
            }).as_object().cloned().unwrap();
            let mut sequence = baseline.clone();
            retain_frame_wait_capture_evidence(None, &baseline, &mut sequence);
            let mut observed = middle.clone();
            retain_frame_wait_capture_evidence(Some(&sequence), &middle, &mut observed);
            let mut latest = baseline.clone();
            retain_frame_wait_capture_evidence(Some(&observed), &baseline, &mut latest);
            assert_eq!(latest["windowMinimizedBefore"], json!(false));
            assert_eq!(latest["windowMinimizedAfter"], json!(false));
            assert_eq!(latest["windowStateChanged"], json!(false));
            assert_eq!(latest["windowStateChangeObserved"], json!(true));
            assert_eq!(latest["minimizedWakeAttempted"], json!(true));
            assert_eq!(latest["minimizedWakeApplied"], json!(true));
            assert_eq!(latest["wokeFromMinimized"], json!(true));
            assert_eq!(latest["zOrderLowered"], json!(true));
            assert_eq!(latest["wakeObservationScope"], json!("latest_recorded_wake_attempt"));
            assert_eq!(latest["frameWaitObservationScope"], json!("capture_samples"));
            assert_eq!(latest["foregroundPreserved"], json!(foreground));
            assert_eq!(latest["cursorPreserved"], json!(cursor));
            assert_eq!(latest["backgroundSafe"], json!(false));
            let outer = window::SessionObservation {
                foreground_preserved: Some(true), cursor_preserved: Some(true),
            };
            attach_wait_observation(&mut latest, outer);
            assert_eq!(latest["providerObservation"]["foregroundPreserved"], json!(foreground));
            assert_eq!(latest["providerObservation"]["cursorPreserved"], json!(cursor));
            assert_eq!(latest["backgroundSafe"], json!(false));
            assert_eq!(latest["verified"], json!(false));
        }
    }

    #[cfg(windows)]
    #[test]
    fn frame_wait_failed_wake_retains_intermediate_minimization() {
        for (before, after, attempted, observed) in [
            (Some(false), Some(false), true, Some(true)),
            (Some(false), None, true, Some(true)),
            (None, Some(false), true, Some(true)),
            (Some(true), Some(true), true, Some(false)),
            (None, None, true, None),
            (Some(false), Some(false), false, Some(false)),
        ] {
            let net = before.zip(after).map(|(a, b)| a != b);
            let mut error = crate::providers::ProviderError::unavailable("wake failed");
            error.payload = json!({
                "windowMinimizedBefore": before, "windowMinimizedAfter": after,
                "windowStateChanged": net, "minimizedWakeAttempted": attempted,
                "minimizedWakeApplied": false, "wakeTargetIdentityPhase": "readback",
                "degradedReason": "minimized_wake_failed", "captureAttempted": false,
                "foregroundPreserved": true, "cursorPreserved": false, "backgroundSafe": false,
            }).as_object().cloned().unwrap();
            let report = frame_wait_capture_failure(error, None, None).payload;
            assert_eq!(report["windowStateChangeObserved"], json!(observed), "{before:?}/{after:?}");
            assert_eq!(report["windowStateChanged"], json!(net));
            assert_eq!(report["minimizedWakeApplied"], false);
            assert_eq!(report["foregroundPreserved"], true);
            assert_eq!(report["cursorPreserved"], false);
            assert_eq!(report["dispatched"], false);
            assert_eq!(report["verified"], false);
            assert_eq!(report["visualChangeObserved"], Value::Null);
        }
    }

    #[cfg(windows)]
    #[test]
    fn frame_wait_sequence_retains_unknown_minimized_samples() {
        for (before, after) in [(None, Some(false)), (Some(false), None)] {
            let baseline = json!({
                "windowMinimizedBefore": before, "windowMinimizedAfter": false,
                "windowStateChanged": before,
                "minimizedWakeAttempted": false, "minimizedWakeApplied": false,
                "wokeFromMinimized": false,
                "foregroundPreserved": true, "cursorPreserved": true, "backgroundSafe": true,
            }).as_object().cloned().unwrap();
            let current = json!({
                "windowMinimizedBefore": false, "windowMinimizedAfter": after,
                "windowStateChanged": after,
                "minimizedWakeAttempted": false, "minimizedWakeApplied": false,
                "wokeFromMinimized": false,
                "foregroundPreserved": true, "cursorPreserved": true, "backgroundSafe": true,
            }).as_object().cloned().unwrap();
            let mut report = current.clone();
            retain_frame_wait_capture_evidence(Some(&baseline), &current, &mut report);
            assert_eq!(report["windowMinimizedBefore"], json!(before));
            assert_eq!(report["windowMinimizedAfter"], json!(after));
            assert_eq!(report["windowStateChanged"], Value::Null);
            assert_eq!(report["windowStateChangeObserved"], Value::Null);
            assert_eq!(report["minimizedWakeApplied"], json!(false));
            assert_eq!(report["verified"], json!(false));
        }
        let baseline = json!({
            "windowMinimizedBefore": true, "windowMinimizedAfter": null, "windowStateChanged": null,
        }).as_object().cloned().unwrap();
        let current = json!({
            "windowMinimizedBefore": null, "windowMinimizedAfter": false, "windowStateChanged": null,
        }).as_object().cloned().unwrap();
        let mut report = current.clone();
        retain_frame_wait_capture_evidence(Some(&baseline), &current, &mut report);
        assert_eq!(report["windowStateChanged"], json!(true));
        assert_eq!(report["windowStateChangeObserved"], json!(true));
    }

    #[cfg(windows)]
    #[test]
    fn wait_preflight_observes_restore_without_attributing_a_wake() {
        let mut frame = wake_frame();
        let wake = frame.window_wake.as_mut().unwrap();
        wake.was_minimized = false;
        wake.applied = false;
        wake.z_order_lowered = false;
        wake.z_order_at_bottom = None;
        wake.z_order_above_shell = None;
        for after in [Some(true), None] {
            frame.window_minimized_after = after;
            let sample = frame.capture_evidence();
            let visual = retain_visual_wait_observation(None, Ok(sample.clone())).unwrap();
            let mut first = sample.clone();
            retain_frame_wait_capture_evidence(None, &sample, &mut first);
            let mut later = first.clone();
            retain_frame_wait_capture_evidence(Some(&first), &sample, &mut later);
            for report in [&visual, &first, &later] {
                assert_eq!(report["windowStateChangeObserved"], true);
                assert_eq!(report["windowStateChanged"], json!(after.map(|value| !value)));
                assert_eq!(report["minimizedWakeAttempted"], false);
                assert_eq!(report["minimizedWakeApplied"], false);
                assert_eq!(report["wakeObservationScope"], "latest_wake_preflight");
                assert_eq!(report["foregroundPreserved"], true);
                assert_eq!(report["cursorPreserved"], true);
                assert_eq!(report["dispatched"], false);
                assert_eq!(report["verified"], false);
            }
        }
        for matched in [Some(false), None] {
            frame.window_wake.as_mut().unwrap().identity_matched = matched;
            let report = retain_visual_wait_observation(None, Ok(frame.capture_evidence())).unwrap();
            assert_eq!(report["windowStateChangeObserved"], Value::Null);
            assert_eq!(report["backgroundSafe"], false);
        }
    }

    #[cfg(windows)]
    #[test]
    fn frame_wait_sequence_keeps_preflight_scope_until_the_next_attempt() {
        let mut baseline = wake_frame();
        baseline.window_wake.as_mut().unwrap().identity_phase = window::WakeIdentityPhase::AfterSettle;
        let mut current = wake_frame();
        // The window was already restored by the time the wake helper checked it.
        let wake = current.window_wake.as_mut().unwrap();
        wake.was_minimized = false;
        wake.applied = false;
        wake.z_order_lowered = false;
        wake.z_order_at_bottom = None;
        wake.z_order_above_shell = None;
        assert!(wake.safe_to_continue());
        let (mut frames, _) = FrameWait::begin(&baseline, None).unwrap();
        let (_, prior) = frames.compare(&current, 0.01, 16, None).unwrap();
        assert_eq!(prior["afterCapture"]["minimizedWakeAttempted"], false);
        assert_eq!(prior["wakeObservationScope"], "latest_wake_preflight");
        current.window_wake = None;
        current.window_minimized_before = Some(false);
        current.session_observation.cursor_preserved = Some(false);
        let (_, report) = frames.compare(&current, 0.01, 16, Some(&prior)).unwrap();
        let mut evidence = JsonObject::new();
        copy_observation_evidence(&report, &mut evidence);
        for view in [&report, &evidence] {
            assert_eq!(view["wakeObservationScope"], "latest_wake_preflight");
            assert_eq!(view["wakeTargetIdentityPhase"], "readback");
            assert_eq!(view["minimizedWakeAttempted"], true);
            assert_eq!(view["minimizedWakeApplied"], true);
            assert_eq!(view["zOrderLowered"], false);
            assert!(!view.contains_key("wakeSettledZOrder"));
            assert!(!view.contains_key("wakeSettledMinimized"));
            assert_eq!(view["wakeCursorPreserved"], true);
            assert_eq!(view["cursorPreserved"], false);
            assert_eq!(view["foregroundPreserved"], true);
            assert_eq!(view["backgroundSafe"], false);
            assert_eq!(view["dispatched"], false);
            assert_eq!(view["verified"], false);
        }
        let (_, next) = frames.compare(&baseline, 0.01, 16, Some(&report)).unwrap();
        assert_eq!(next["wakeObservationScope"], "latest_recorded_wake_attempt");
        assert_eq!(next["wakeTargetIdentityPhase"], "after_settle");
        assert_eq!(next["cursorPreserved"], false);
    }

    #[cfg(windows)]
    #[test]
    fn visual_wait_sequence_retains_confirmed_restore_when_minimized_again() {
        let mut frame = wake_frame();
        for after in [Some(true), None] {
            frame.window_minimized_after = after;
            let report = retain_visual_wait_observation(None, Ok(frame.capture_evidence())).unwrap();
            assert_eq!(report["windowStateChanged"], json!(after.map(|value| !value)));
            assert_eq!(report["windowStateChangeObserved"], true);
            assert_eq!(report["visualChangeObserved"], Value::Null);
            assert_eq!(report["verified"], false);
        }
    }

    #[cfg(windows)]
    #[test]
    fn frame_wait_preflight_loss_replaces_prior_identity_without_losing_history() {
        let prior = json!({
            "minimizedWakeAttempted":true, "minimizedWakeApplied":true,
            "wakeTargetIdentityPhase":"after_settle", "wakeTargetIdentityMatched":true,
        }).as_object().unwrap().clone();
        let latest = json!({
            "minimizedWakeAttempted":false, "minimizedWakeApplied":false,
            "wakeTargetIdentityPhase":"before_wake", "wakeTargetIdentityMatched":null,
            "wakeError":"missing owner",
        }).as_object().unwrap().clone();
        let mut result = JsonObject::new();
        retain_frame_wait_capture_evidence(Some(&prior), &latest, &mut result);
        assert_eq!(result["minimizedWakeApplied"], true);
        assert_eq!(result["wakeTargetIdentityPhase"], "before_wake");
        assert_eq!(result["wakeTargetIdentityMatched"], Value::Null);
        assert_eq!(result["wakeObservationScope"], "latest_wake_preflight");
        assert_eq!(result["wakeError"], "missing owner");
    }

    #[cfg(windows)]
    #[test]
    fn frame_wait_failure_keeps_latest_diagnostics_and_historical_wake() {
        let baseline = json!({
            "route": "wgc-d3d11", "captureProduced": true,
            "windowMinimizedBefore": true, "windowMinimizedAfter": false,
            "windowStateChanged": true, "minimizedWakeAttempted": true,
            "minimizedWakeApplied": true, "wokeFromMinimized": true,
            "zOrderLowered": true, "wakeZOrderAtBottom": true,
            "wakeForegroundPreserved": true, "wakeCursorPreserved": true, "wakeError": "older diagnostic",
            "wakeSettledZOrder": { "boundary": "absolute_bottom" },
            "wakeSettledMinimized": false,
            "foregroundPreserved": true, "cursorPreserved": true, "backgroundSafe": true,
        }).as_object().cloned().unwrap();
        let current = json!({
            "route": "none", "captureRoute": "none", "captureAttempted": false,
            "captureProduced": false, "captureStage": "latest-failed-wake",
            "degradedReason": "minimized_wake_failed", "wgcError": "latest native diagnostic",
            "wgcCleanup": { "apiAcknowledged": false },
            "windowMinimizedBefore": true, "windowMinimizedAfter": null,
            "windowStateChanged": null, "minimizedWakeAttempted": true,
            "minimizedWakeApplied": false, "wokeFromMinimized": false,
            "zOrderLowered": false, "wakeZOrderAtBottom": null,
            "wakeForegroundPreserved": null, "wakeCursorPreserved": false, "wakeError": "latest failed wake",
            "foregroundPreserved": null, "cursorPreserved": false, "backgroundSafe": false,
        }).as_object().cloned().unwrap();
        let mut prior = baseline.clone();
        prior.insert("observationStatus".to_string(), json!("no_change_observed"));
        let error = crate::providers::ProviderError::new(
            "provider_unavailable", "latest capture failed", current.clone(),
        );
        let error = frame_wait_capture_failure(error, Some(&baseline), Some(&prior));
        assert_eq!(error.code, "provider_unavailable");
        assert_eq!(error.message, "latest capture failed");
        assert_eq!(error.payload["wakeCursorPreserved"], false);
        for (key, value) in &current {
            assert_eq!(error.payload["afterCapture"][key], *value, "{key}");
        }
        assert_eq!(error.payload["afterCapture"]["error"], json!({
            "code": "provider_unavailable", "message": "latest capture failed",
        }));
        assert_eq!(error.payload["beforeCapture"], json!(baseline));
        assert_eq!(error.payload["minimizedWakeApplied"], json!(true));
        assert_eq!(error.payload["wokeFromMinimized"], json!(true));
        assert_eq!(error.payload["windowMinimizedBefore"], json!(true));
        assert_eq!(error.payload["windowMinimizedAfter"], Value::Null);
        assert_eq!(error.payload["windowStateChanged"], Value::Null);
        assert_eq!(error.payload["windowStateChangeObserved"], json!(true));
        assert_eq!(error.payload["zOrderLowered"], json!(false));
        assert_eq!(error.payload["wakeZOrderAtBottom"], Value::Null);
        assert!(!error.payload.contains_key("wakeSettledZOrder"));
        assert!(!error.payload.contains_key("wakeSettledMinimized"));
        assert_eq!(error.payload["wakeError"], json!("latest failed wake"));
        assert_eq!(error.payload["foregroundPreserved"], Value::Null);
        assert_eq!(error.payload["cursorPreserved"], json!(false));
        assert_eq!(error.payload["backgroundSafe"], json!(false));
        assert_eq!(error.payload["captureStage"], current["captureStage"]);
        assert_eq!(error.payload["wgcError"], current["wgcError"]);
        assert_eq!(error.payload["wgcCleanup"], current["wgcCleanup"]);
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        let failure = runtime.wait_for_provider_failure(
            &tool, now_ms(), error, 2, Instant::now(), Some(prior.clone()),
        );
        assert_eq!(failure["error"]["code"], json!("provider_unavailable"));
        assert_eq!(failure["error"]["message"], json!("latest capture failed"));
        assert_eq!(failure["evidence"]["lastObservation"], json!(prior));
        assert_eq!(failure["evidence"]["afterCapture"]["captureProduced"], json!(false));
        for key in ["dispatched", "observationCompleted", "matched", "conditionVerified", "verified"] {
            assert_eq!(failure["evidence"][key], json!(false), "{key}");
        }
        assert_eq!(failure["evidence"]["visualChangeObserved"], Value::Null);
    }

    #[cfg(windows)]
    #[test]
    fn frame_wait_retains_transient_change_after_reversion_route_switch_and_failure() {
        let mut baseline = wake_frame();
        baseline.width = 2;
        baseline.rgba = vec![255; 8];
        let mut sample = baseline.clone();
        sample.window_wake = None;
        sample.window_minimized_before = Some(false);
        let (mut frames, _) = FrameWait::begin(&baseline, None).unwrap();
        let (matched, unchanged) = frames.compare(&sample, 0.75, 16, None).unwrap();
        assert!(!matched);
        assert_eq!(unchanged["visualChangeObservedDuringWait"], json!(false));
        sample.rgba[0] -= 16;
        let (matched, transient) = frames.compare(&sample, 0.75, 16, Some(&unchanged)).unwrap();
        assert!(!matched);
        assert_eq!(transient["diff"]["changedRatio"], json!(0.5));
        sample.rgba[0] += 16;
        let (matched, restored) = frames.compare(&sample, 0.75, 16, Some(&transient)).unwrap();
        assert!(!matched);
        let mut evidence = JsonObject::new();
        copy_observation_evidence(&restored, &mut evidence);
        assert_eq!(evidence["visualChangeObserved"], json!(false));
        assert_eq!(evidence["visualChangeObservedDuringWait"], json!(true));
        assert_eq!(evidence["diff"]["changedPixels"], json!(0));
        sample.route = "print-window";
        for (prior, expected) in [(&restored, true), (&unchanged, false)] {
            let (matched, skipped) = frames.compare(&sample, 0.75, 16, Some(prior)).unwrap();
            assert!(!matched);
            let err = frame_wait_capture_failure(
                crate::providers::ProviderError::new("provider_unavailable", "sample", JsonObject::new()),
                Some(&baseline.capture_evidence()), Some(&skipped),
            );
            for view in [&skipped, &err.payload] {
                assert_eq!(view["visualChangeObserved"], Value::Null);
                assert_eq!(view["visualChangeObservedDuringWait"], json!(expected));
                assert_eq!(view["minimizedWakeApplied"], json!(true));
                assert_eq!(view["dispatched"], json!(false));
                assert_eq!(view["verified"], json!(false));
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn frame_wait_distinguishes_observed_pixels_from_the_required_ratio() {
        let mut baseline = wake_frame();
        baseline.width = 2;
        baseline.rgba = vec![255; 8];
        let mut current = baseline.clone();
        current.rgba[0] -= 16;
        current.rgba[4] -= 15;
        current.rgba[7] = 0;
        let (mut frames, _) = FrameWait::begin(&baseline, None).unwrap();
        let (matched, report) = frames.compare(&current, 0.75, 16, None).unwrap();
        assert!(!matched);
        let mut evidence = JsonObject::new();
        copy_observation_evidence(&report, &mut evidence);
        assert_eq!(evidence["observationStatus"], json!("change_observed"));
        assert_eq!(evidence["visualChangeObserved"], json!(true));
        assert_eq!(evidence["diff"]["changedPixels"], json!(1));
        assert_eq!(evidence["diff"]["sampledPixels"], json!(2));
        assert_eq!(evidence["diff"]["changedRatio"], json!(0.5));
        assert_eq!(evidence["diff"]["minChangeRatio"], json!(0.75));
        assert_eq!(evidence["diff"]["channelThreshold"], json!(16));
        assert_eq!(evidence["dispatched"], json!(false));
        assert_eq!(evidence["verified"], json!(false));

        let (matched, report) = frames.compare(&current, 0.5, 16, None).unwrap();
        assert!(matched);
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("observe.waitFor").unwrap();
        let result = runtime.wait_for_matched(&tool, now_ms(), "frame_changed", 1, Instant::now(), report);
        let summary = crate::result::apply_evidence_level(result, Some("summary"), None);
        assert_eq!(summary["evidence"]["diff"], summary["summary"]["diff"]);
        assert_eq!(summary["evidence"]["diff"]["changedRatio"], json!(0.5));
        assert_eq!(summary["evidence"]["diff"]["minChangeRatio"], json!(0.5));
        assert_eq!(summary["evidence"]["visualChangeObservedDuringWait"], json!(true));
        assert_eq!(summary["summary"]["visualChangeObservedDuringWait"], json!(true));
        assert_eq!(summary["evidence"]["conditionVerified"], json!(true));
        assert_eq!(summary["evidence"]["verified"], json!(false));

        let (matched, report) = frames.compare(&current, 0.5, 17, None).unwrap();
        assert!(!matched);
        assert_eq!(report["visualChangeObserved"], json!(false));
        assert_eq!(report["diff"]["changedPixels"], json!(0));
    }

    #[cfg(windows)]
    #[test]
    fn frame_resize_reports_geometry_change_without_fabricating_pixel_diff() {
        let baseline = screenshot::InMemoryFrame {
            route: "test-frame", degraded_reason: Some("test-fallback"), wgc_error: Some("test WGC error".to_string()),
            wgc_runtime_lifetime: None,
            wgc_cleanup: None,
            width: 1, height: 1, left: 0, top: 0, rgba: vec![255; 4], all_black: false,
            session_observation: window::SessionObservation::default(),
            window_minimized_before: Some(false), window_minimized_after: Some(false),
            minimized_strategy: screenshot::MinimizedStrategy::ReportOnly, window_wake: None,
            print_window_source_dimensions: None,
            print_window_worker: None,
            frame_byte_budget: None,
            capture_cursor: false, wgc_observation: Default::default(),
        };
        let mut current = baseline.clone();
        current.width = 2;
        current.rgba = vec![255; 8];
        let (mut frames, _) = FrameWait::begin(&baseline, None).unwrap();
        let (changed, report) = frames.compare(&current, 0.01, 16, None).unwrap();
        assert!(changed);
        assert_eq!(report["resized"], json!(true));
        assert_eq!(report["visualChangeObservedDuringWait"], json!(true));
        assert_eq!(report["diff"], Value::Null);
        assert_eq!(report["verified"], json!(false));
        assert_eq!(report["backgroundSafe"], json!(false));
        assert_eq!(report["beforeCapture"]["wgcError"], json!("test WGC error"));
        for (key, dimensions, byte_count) in [
            ("beforeCapture", json!({ "width": 1, "height": 1 }), 4),
            ("afterCapture", json!({ "width": 2, "height": 1 }), 8),
        ] {
            let capture = report[key].as_object().unwrap();
            for phase in [
                "captureAttempted", "captureProduced", "captureFrameReadbackCompleted", "captureOutputDelivered",
            ] {
                assert_eq!(capture[phase], json!(true), "{key}.{phase}");
            }
            assert_eq!(capture["captureFrameDimensions"], dimensions);
            assert_eq!(capture["captureFrameByteCount"], json!(byte_count));
            assert_eq!(capture["printWindowFallbackAttempted"], json!(false));
            assert_eq!(capture["foregroundPreserved"], Value::Null);
            assert_eq!(capture["cursorPreserved"], Value::Null);
            assert_eq!(capture["backgroundSafe"], json!(false));
        }
        assert_eq!(report["captureFrameDimensions"], report["afterCapture"]["captureFrameDimensions"]);
        assert_eq!(report["captureFrameByteCount"], report["afterCapture"]["captureFrameByteCount"]);

        let (changed, unchanged) = frames.compare(&baseline, 0.01, 16, None).unwrap();
        assert!(!changed);
        assert_eq!(unchanged["diff"]["changedRatio"], json!(0.0));
        assert_eq!(unchanged["verified"], json!(false));
        assert_eq!(unchanged["beforeCapture"]["captureFrameByteCount"], json!(4));
        assert_eq!(unchanged["afterCapture"]["captureFrameByteCount"], json!(4));
    }

    #[test]
    fn window_isolation_discover_cdp_preserves_integral_floats_and_rejects_invalid_ports_and_timeouts() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("window.isolation").unwrap();
        for (args, expected_ports, expected_timeout) in [
            (
                json!({ "action": "discover_cdp" }),
                vec![9222u16, 9223, 9229, 9333],
                150u64,
            ),
            (
                json!({ "action": "discover_cdp", "cdpPorts": [], "timeoutMs": 50.0 }),
                vec![9222, 9223, 9229, 9333],
                50,
            ),
            (
                json!({ "action": "discover_cdp", "cdpPorts": [9222.0, 65535], "timeoutMs": 2000.0 }),
                vec![9222, 65535],
                2000,
            ),
        ] {
            let res = runtime.window_isolation_with_discover(
                &tool,
                now_ms(),
                args.as_object().unwrap(),
                |ports, timeout| {
                    assert_eq!(ports, expected_ports.as_slice(), "{args}");
                    assert_eq!(timeout, Duration::from_millis(expected_timeout), "{args}");
                    Vec::new()
                },
            );
            assert_eq!(res["ok"], json!(true), "{args}");
            assert_eq!(res["data"]["probedPorts"], json!(expected_ports));
            assert_eq!(res["data"]["timeoutMs"], json!(expected_timeout));
            assert_eq!(res["evidence"]["cdpDiscoveryAttempted"], json!(true));
            assert_eq!(res["evidence"]["timeoutMs"], json!(expected_timeout));
        }

        for (args, expected_path) in [
            (json!({ "action": 123 }), "$.action"),
            (json!({ "action": "unknown" }), "$.action"),
            (json!({ "action": "inspect", "windowHandleHash": 42 }), "$.windowHandleHash"),
            (json!({ "action": "inspect", "windowHandleHash": "   " }), "$.windowHandleHash"),
            (json!({ "action": "discover_cdp", "timeoutMs": 49 }), "$.timeoutMs"),
            (json!({ "action": "discover_cdp", "timeoutMs": 2001 }), "$.timeoutMs"),
            (json!({ "action": "discover_cdp", "timeoutMs": 100.5 }), "$.timeoutMs"),
            (json!({ "action": "discover_cdp", "cdpPorts": "9222" }), "$.cdpPorts"),
            (json!({ "action": "discover_cdp", "cdpPorts": [0] }), "$.cdpPorts[0]"),
            (json!({ "action": "discover_cdp", "cdpPorts": [65536] }), "$.cdpPorts[0]"),
            (json!({ "action": "discover_cdp", "cdpPorts": [9222, 9223.5] }), "$.cdpPorts[1]"),
            (
                json!({
                    "action": "discover_cdp",
                    "cdpPorts": [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17]
                }),
                "$.cdpPorts",
            ),
            (json!({ "action": "move_to_desktop" }), "$.windowHandleHash"),
            (json!({ "action": "move_to_desktop", "windowHandleHash": "abc" }), "$.desktopId"),
            (json!({ "action": "move_to_desktop", "windowHandleHash": "abc",
                "desktopId": "{12345678-9abc-def0-1234-56789abcdef0" }), "$.desktopId"),
        ] {
            let called = std::cell::Cell::new(false);
            let res = runtime.window_isolation_with_discover(
                &tool,
                now_ms(),
                args.as_object().unwrap(),
                |_, _| {
                    called.set(true);
                    Vec::new()
                },
            );
            assert!(!called.get(), "{args}");
            assert_eq!(res["ok"], json!(false), "{args}");
            assert_eq!(res["error"]["code"], json!("validation_failed"), "{args}");
            assert_eq!(res["evidence"]["inputPath"], json!(expected_path), "{args}");
            assert_eq!(res["evidence"]["cdpDiscoveryAttempted"], json!(false));
            assert_eq!(res["evidence"]["route"], json!("none"));
            assert_eq!(res["evidence"]["dispatchPrimitiveAttempts"], json!(0));
            assert_eq!(res["evidence"]["dispatched"], json!(false));
            assert_eq!(res["evidence"]["verified"], json!(false));
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn unavailable_window_enumeration_preserves_session_state_and_returns_failure() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let start = runtime.run_tool("observe.start", &json!({"includeWindowSummary": false}));
        let session_id = start["data"]["sessionId"].as_str().unwrap();
        let before = runtime.live_session(session_id).unwrap();
        for name in ["observe.snapshot", "observe.events"] {
            let result = runtime.run_tool(name, &json!({"sessionId": session_id, "refresh": true}));
            assert_eq!(result["error"]["code"], json!("provider_unavailable"));
            let after = runtime.live_session(session_id).unwrap();
            assert_eq!(after.cursor, before.cursor);
            assert_eq!(after.last_refreshed_at, before.last_refreshed_at);
            assert_eq!(after.window_summary, before.window_summary);
        }
        let start = runtime.run_tool("observe.start", &json!({}));
        assert_eq!(start["error"]["code"], json!("provider_unavailable"));
        assert_eq!(start["evidence"]["windowEnumerationAttempted"], true);
        for key in ["nativeUiaSubscriptionAttempted", "sessionStored", "minimizedWakeAttempted", "verified"] {
            assert_eq!(start["evidence"][key], false, "{key}");
        }
        for key in ["foregroundPreserved", "cursorPreserved"] {
            assert_eq!(start["evidence"].get(key), Some(&Value::Null));
        }
    }

    #[test]
    fn provider_health_does_not_assume_external_agent_status() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for args in [json!({}), json!({ "providers": ["agent"] })] {
            let result = runtime.run_tool("provider.health", &args);
            let agent = &result["data"]["providers"]["agent"];
            assert_eq!(agent["status"], "unknown");
            assert_eq!(agent["hostedByCurrentProcess"], false);
            assert!(agent.get("pid").is_none());
        }
    }

    #[test]
    fn capabilities_provider_health_and_observe_session_tools_reject_malformed_inputs_before_side_effects() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());

        let bad_caps = runtime.run_tool("capabilities.list", &json!({ "includeHidden": "true" }));
        assert_eq!(bad_caps["error"]["code"], json!("validation_failed"));
        assert_eq!(bad_caps["evidence"]["inputPath"], json!("$.includeHidden"));
        assert_eq!(bad_caps["evidence"]["dispatched"], json!(false));
        assert_eq!(bad_caps["evidence"]["verified"], json!(false));

        for (args, expected_path) in [
            (json!({ "providers": "core" }), "$.providers"),
            (json!({ "providers": [123] }), "$.providers[0]"),
            (json!({ "providers": ["core", false] }), "$.providers[1]"),
        ] {
            let res = runtime.run_tool("provider.health", &args);
            assert_eq!(res["error"]["code"], json!("validation_failed"), "{args}");
            assert_eq!(res["evidence"]["inputPath"], json!(expected_path), "{args}");
            assert_eq!(res["evidence"]["dispatched"], json!(false));
            assert_eq!(res["evidence"]["verified"], json!(false));
        }
        let filtered = runtime.run_tool("provider.health", &json!({ "providers": ["core"] }));
        assert_eq!(filtered["ok"], json!(true));
        assert_eq!(filtered["data"]["providers"].as_object().unwrap().len(), 1);

        for (args, expected_path) in [
            (
                json!({ "ttlMs": 999, "includeWindowSummary": "false" }),
                "$.ttlMs",
            ),
            (
                json!({ "includeWindowSummary": "false" }),
                "$.includeWindowSummary",
            ),
            (
                json!({ "includeWindowSummary": false, "includeUiaEvents": "true" }),
                "$.includeUiaEvents",
            ),
            (
                json!({ "includeWindowSummary": false, "hints": [] }),
                "$.hints",
            ),
            (
                json!({ "includeWindowSummary": false, "windowHandleHash": 12 }),
                "$.windowHandleHash",
            ),
            (
                json!({ "includeWindowSummary": false, "hints": { "windowHandleHash": true } }),
                "$.hints.windowHandleHash",
            ),
            (
                json!({ "includeWindowSummary": false, "includeUiaEvents": true }),
                "$.windowHandleHash",
            ),
        ] {
            let res = runtime.run_tool("observe.start", &args);
            assert_eq!(res["error"]["code"], json!("validation_failed"), "{args}");
            assert_eq!(res["evidence"]["inputPath"], json!(expected_path), "{args}");
            assert_eq!(res["evidence"]["sessionStored"], json!(false));
            assert_eq!(res["evidence"]["windowEnumerationAttempted"], json!(false));
            assert_eq!(res["evidence"]["nativeUiaSubscriptionAttempted"], json!(false));
            assert_eq!(res["evidence"]["dispatched"], json!(false));
            assert_eq!(res["evidence"]["verified"], json!(false));
        }
        assert!(runtime.state.read().unwrap().sessions.is_empty());

        for (tool_name, args, expected_path) in [
            ("observe.snapshot", json!({}), "$.sessionId"),
            ("observe.snapshot", json!({ "sessionId": "  " }), "$.sessionId"),
            ("observe.snapshot", json!({ "sessionId": 10 }), "$.sessionId"),
            ("observe.snapshot", json!({ "sessionId": "s1", "refresh": "true" }), "$.refresh"),
            ("observe.snapshot", json!({ "sessionId": "s1", "includeFrameDiff": 1 }), "$.includeFrameDiff"),
            ("observe.snapshot", json!({ "sessionId": "s1", "windowHandleHash": false }), "$.windowHandleHash"),
            ("observe.events", json!({}), "$.sessionId"),
            ("observe.events", json!({ "sessionId": " " }), "$.sessionId"),
            ("observe.events", json!({ "sessionId": "s1", "refresh": "false" }), "$.refresh"),
            ("observe.stop", json!({}), "$.sessionId"),
            ("observe.stop", json!({ "sessionId": "" }), "$.sessionId"),
            ("observe.stop", json!({ "sessionId": 5 }), "$.sessionId"),
        ] {
            let res = runtime.run_tool(tool_name, &args);
            assert_eq!(res["error"]["code"], json!("validation_failed"), "{tool_name}: {args}");
            assert_eq!(res["evidence"]["inputPath"], json!(expected_path), "{tool_name}: {args}");
            assert_eq!(res["evidence"]["dispatched"], json!(false), "{tool_name}: {args}");
            assert_eq!(res["evidence"]["verified"], json!(false), "{tool_name}: {args}");
        }

        for (bad_wait, expected_path) in [
            (json!({ "condition": "window_present", "unexpected": 1 }), "$.unexpected"),
            (json!({ "condition": "unknown_cond" }), "$.condition"),
            (json!({ "condition": "window_present", "query": "bad" }), "$.query"),
            (json!({ "condition": "window_present", "windowHandleHash": 123 }), "$.windowHandleHash"),
            (json!({ "condition": "window_present", "windowHandleHash": "   " }), "$.windowHandleHash"),
            (
                json!({
                    "condition": "window_present",
                    "windowHandleHash": "h1",
                    "query": { "windowHandleHash": "h2" }
                }),
                "$.windowHandleHash",
            ),
            (json!({ "condition": "frame_changed" }), "$.windowHandleHash"),
            (json!({ "condition": "window_present", "query": {} }), "$.query"),
            (
                json!({ "condition": "window_absent", "query": { "titleContains": 123 } }),
                "$.query.titleContains",
            ),
            (
                json!({ "condition": "window_absent", "query": { "processName": "   " } }),
                "$.query.processName",
            ),
        ] {
            let res = runtime.run_tool("observe.waitFor", &bad_wait);
            assert_eq!(res["ok"], json!(false), "{bad_wait}: {res:?}");
            assert_eq!(res["error"]["code"], json!("validation_failed"), "{bad_wait}: {res:?}");
            let ev = &res["evidence"];
            assert_eq!(ev["inputPath"], json!(expected_path), "{bad_wait}: {ev}");
            assert_eq!(ev["captureAttempted"], json!(false), "{bad_wait}");
            assert_eq!(ev["dispatched"], json!(false), "{bad_wait}");
            assert_eq!(ev["matched"], json!(false), "{bad_wait}");
            assert_eq!(ev["conditionVerified"], json!(false), "{bad_wait}");
            assert_eq!(ev["verified"], json!(false), "{bad_wait}");
        }
    }

    #[test]
    fn provider_health_warns_about_unmatched_filters_without_dropping_known_results() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for (names, count, path, has_core) in [
            (json!(["typo"]), 1, "$.providers[0]", false),
            (json!(["core", "typo", "core", "UIA"]), 2, "$.providers[1]", true),
        ] {
            let result = runtime.run_tool("provider.health", &json!({ "providers": names }));
            assert_eq!(result["ok"], true);
            assert_eq!(result["evidence"]["requested"], names);
            assert!(result["data"].get("nativeUiaEvents").is_none());
            let summary = crate::result::apply_evidence_level(result, None, None);
            assert_eq!(summary["summary"]["unmatchedProviderCount"], count);
            let providers = summary["summary"]["providers"].as_object().unwrap();
            assert_eq!(providers.len(), usize::from(has_core));
            if has_core {
                assert_eq!(providers["core"]["status"], "available");
            }
            assert_eq!(summary["warningCount"], 1);
            let warning = summary["warnings"][0].as_str().unwrap();
            assert!(warning.contains(path) && warning.contains("uia"));
            assert!(!warning.contains("typo"));
        }
        for args in [json!({}), json!({ "providers": [] }), json!({ "providers": ["core", "core"] })] {
            let result = runtime.run_tool("provider.health", &args);
            assert_eq!(result["data"]["providers"]["core"]["status"], "available");
            assert_eq!(result["data"]["unmatchedProviderCount"], 0);
            assert_eq!(result["warnings"], json!([]));
        }
    }
}
