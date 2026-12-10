use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::SERVER_VERSION;
use crate::catalog::{
    DEFAULT_TOOL_NAMES, EXPLICIT_ENV_ONLY_TOOL_NAMES, HIDDEN_TOOL_NAMES, list_capability_states,
    is_trusted_full_auto, list_profile_gate_manifests, profile_gate_manifest,
    resolve_automation_profile,
};
use crate::providers::{bounds_object, dom, isolation, maa, ocr, screenshot, uia, vision, window};
use crate::result::{failure, now_ms, success, trace_id};
use crate::types::{JsonObject, ToolDefinition};

use super::{ObservationSession, Runtime};

impl Runtime {
    pub(super) fn health(&self, tool: &ToolDefinition, started_at: i64) -> JsonObject {
        let visible: Vec<&str> = self.list_tools().into_iter().map(|t| t.name).collect();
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
        data.insert("heavyProvidersStarted".to_string(), json!(false));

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
        let include_hidden = args
            .get("includeHidden")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut visible_tools: Vec<&str> = Vec::new();
        let mut enabled_optional_tools: Vec<&str> = Vec::new();
        for item in self.list_tools() {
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
        evidence.insert("heavyProvidersStarted".to_string(), json!(false));

        success(tool, started_at, data, evidence)
    }

    pub(super) fn provider_health(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let requested: Vec<String> = args
            .get("providers")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();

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
            ("agent", "stopped"),
        ];
        for (provider_name, status) in all_statuses {
            if requested.is_empty() || requested.iter().any(|r| r == provider_name) {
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

        let mut data = JsonObject::new();
        data.insert("providers".to_string(), Value::Object(providers));
        let mut evidence = JsonObject::new();
        evidence.insert("requested".to_string(), json!(requested));
        evidence.insert("nativeRuntime".to_string(), json!("rust"));
        success(tool, started_at, data, evidence)
    }

    pub(super) fn observe_start(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        let ttl_ms = args
            .get("ttlMs")
            .and_then(Value::as_i64)
            .unwrap_or(300_000)
            .clamp(1_000, 1_800_000);
        let include_window_summary = args
            .get("includeWindowSummary")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let hints = args
            .get("hints")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let now = now_ms();
        let session_id = format!("obs_{}", trace_id());
        let expires_at = now.saturating_add(ttl_ms);
        let initial_windows = if include_window_summary {
            collect_lightweight_window_summary(64)
        } else {
            Vec::new()
        };
        let active_hash = current_active_window_hash();
        let mut session = ObservationSession {
            id: session_id.clone(),
            created_at: now,
            last_refreshed_at: now,
            expires_at,
            cursor: 0,
            dropped_events: 0,
            events: Vec::new(),
            hints,
            window_summary: initial_windows.clone(),
            active_window_hash: active_hash.clone(),
            last_frame_hash: None,
            screenshots_started: 0,
        };
        let mut start_ev = JsonObject::new();
        start_ev.insert("type".to_string(), json!("session_started"));
        start_ev.insert("timestampMs".to_string(), json!(now));
        start_ev.insert("windowCount".to_string(), json!(initial_windows.len()));
        if let Some(ref ah) = active_hash {
            start_ev.insert("activeWindowHash".to_string(), json!(ah));
        }
        session.push_event(start_ev);
        self.store_session(session);

        let mut data = JsonObject::new();
        data.insert("sessionId".to_string(), json!(session_id));
        data.insert("ttlMs".to_string(), json!(ttl_ms));
        data.insert("expiresAt".to_string(), json!(expires_at));
        data.insert("providerState".to_string(), json!("lightweight"));
        data.insert(
            "initialWindowSummary".to_string(),
            Value::Array(initial_windows.into_iter().map(Value::Object).collect()),
        );
        if let Some(ah) = active_hash {
            data.insert("activeWindowHash".to_string(), json!(ah));
        }
        data.insert(
            "budget".to_string(),
            json!({
                "screenshotsStarted": 0,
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
        evidence.insert("nativeRuntime".to_string(), json!("rust"));
        success(tool, started_at, data, evidence)
    }

    pub(super) fn observe_snapshot(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let session_id = args.get("sessionId").and_then(Value::as_str).unwrap_or("");
        let refresh = args
            .get("refresh")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let include_frame_diff = args
            .get("includeFrameDiff")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let explicit_watch_hash = args
            .get("windowHandleHash")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(ToString::to_string);

        let mut delta_events: Vec<JsonObject> = Vec::new();
        let session = if refresh || include_frame_diff {
            let curr_windows = collect_lightweight_window_summary(64);
            let curr_active = current_active_window_hash();
            let now = now_ms();
            let Some(updated) = self.update_session(session_id, |s| {
                let mut emitted = diff_window_summaries(
                    &s.window_summary,
                    &curr_windows,
                    s.active_window_hash.as_deref(),
                    curr_active.as_deref(),
                    now,
                );
                s.window_summary = curr_windows;
                s.active_window_hash = curr_active;
                s.last_refreshed_at = now;

                if include_frame_diff {
                    let watch_hash = explicit_watch_hash.clone().or_else(|| {
                        s.hints
                            .get("windowHandleHash")
                            .and_then(Value::as_str)
                            .map(ToString::to_string)
                    });
                    #[cfg(windows)]
                    if let Some(ref wh) = watch_hash
                        && let Ok(frame) = screenshot::capture_window_rgba(wh)
                    {
                        s.screenshots_started = s.screenshots_started.saturating_add(1);
                        let frame_hash = hash_rgba_frame(&frame.rgba, frame.width, frame.height);
                        if let Some(ref prev_hash) = s.last_frame_hash
                            && prev_hash != &frame_hash
                        {
                            let mut ev = JsonObject::new();
                            ev.insert("type".to_string(), json!("frame_changed"));
                            ev.insert("timestampMs".to_string(), json!(now));
                            ev.insert("windowHandleHash".to_string(), json!(wh));
                            ev.insert("captureRoute".to_string(), json!(frame.route));
                            ev.insert("width".to_string(), json!(frame.width));
                            ev.insert("height".to_string(), json!(frame.height));
                            ev.insert("frameHash".to_string(), json!(frame_hash));
                            emitted.push(ev);
                        }
                        s.last_frame_hash = Some(frame_hash);
                    }
                    #[cfg(not(windows))]
                    let _ = watch_hash;
                }

                for ev in &emitted {
                    s.push_event(ev.clone());
                }
                delta_events = emitted;
            }) else {
                let mut ev = JsonObject::new();
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                return failure(
                    tool,
                    started_at,
                    "target_not_found",
                    "Observation session was not found or expired.",
                    "Call observe.start to create a fresh session.",
                    ev,
                    false,
                );
            };
            updated
        } else {
            let Some(session) = self.live_session(session_id) else {
                let mut ev = JsonObject::new();
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                return failure(
                    tool,
                    started_at,
                    "target_not_found",
                    "Observation session was not found or expired.",
                    "Call observe.start to create a fresh session.",
                    ev,
                    false,
                );
            };
            session
        };

        let mut data = JsonObject::new();
        data.insert("sessionId".to_string(), json!(session.id));
        data.insert("createdAt".to_string(), json!(session.created_at));
        data.insert("lastRefreshedAt".to_string(), json!(session.last_refreshed_at));
        data.insert("expiresAt".to_string(), json!(session.expires_at));
        data.insert(
            "knownWindows".to_string(),
            Value::Array(session.window_summary.into_iter().map(Value::Object).collect()),
        );
        if let Some(ah) = session.active_window_hash {
            data.insert("activeWindowHash".to_string(), json!(ah));
        }
        data.insert("eventCursor".to_string(), json!(session.cursor));
        if refresh || include_frame_diff {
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
                "fullUiaScansStarted": 0,
                "ocrJobsStarted": 0,
            }),
        );
        let mut evidence = JsonObject::new();
        evidence.insert("cacheOnly".to_string(), json!(!(refresh || include_frame_diff)));
        evidence.insert("refreshed".to_string(), json!(refresh || include_frame_diff));
        evidence.insert(
            "stalenessMs".to_string(),
            json!(now_ms().saturating_sub(session.last_refreshed_at)),
        );
        evidence.insert("nativeRuntime".to_string(), json!("rust"));
        success(tool, started_at, data, evidence)
    }

    pub(super) fn observe_events(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let session_id = args.get("sessionId").and_then(Value::as_str).unwrap_or("");
        let refresh = args
            .get("refresh")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let session = if refresh {
            let curr_windows = collect_lightweight_window_summary(64);
            let curr_active = current_active_window_hash();
            let now = now_ms();
            let Some(updated) = self.update_session(session_id, |s| {
                let emitted = diff_window_summaries(
                    &s.window_summary,
                    &curr_windows,
                    s.active_window_hash.as_deref(),
                    curr_active.as_deref(),
                    now,
                );
                s.window_summary = curr_windows;
                s.active_window_hash = curr_active;
                s.last_refreshed_at = now;
                for ev in emitted {
                    s.push_event(ev);
                }
            }) else {
                let mut ev = JsonObject::new();
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                return failure(
                    tool,
                    started_at,
                    "target_not_found",
                    "Observation session was not found or expired.",
                    "Call observe.start to create a fresh session.",
                    ev,
                    false,
                );
            };
            updated
        } else {
            let Some(session) = self.live_session(session_id) else {
                let mut ev = JsonObject::new();
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                return failure(
                    tool,
                    started_at,
                    "target_not_found",
                    "Observation session was not found or expired.",
                    "Call observe.start to create a fresh session.",
                    ev,
                    false,
                );
            };
            session
        };

        let requested_cursor = args
            .get("cursor")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        let effective_cursor = requested_cursor.max(session.dropped_events).min(session.cursor);
        let start_idx = effective_cursor.saturating_sub(session.dropped_events);
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(25)
            .clamp(1, 100) as usize;
        let end_idx = start_idx.saturating_add(limit).min(session.events.len());
        let events: Vec<Value> = session.events[start_idx..end_idx]
            .iter()
            .cloned()
            .map(Value::Object)
            .collect();
        let next_cursor = effective_cursor + events.len();

        let mut data = JsonObject::new();
        data.insert("sessionId".to_string(), json!(session.id));
        data.insert("cursor".to_string(), json!(effective_cursor));
        data.insert("nextCursor".to_string(), json!(next_cursor));
        data.insert("totalEvents".to_string(), json!(session.cursor));
        data.insert("droppedEvents".to_string(), json!(session.dropped_events));
        data.insert("events".to_string(), Value::Array(events));
        data.insert("bounded".to_string(), json!(true));

        let mut evidence = JsonObject::new();
        evidence.insert("bufferSize".to_string(), json!(session.events.len()));
        evidence.insert("refreshed".to_string(), json!(refresh));
        evidence.insert("nativeRuntime".to_string(), json!("rust"));
        success(tool, started_at, data, evidence)
    }

    pub(super) fn observe_stop(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        let session_id = args.get("sessionId").and_then(Value::as_str).unwrap_or("");
        let existed = self.delete_session(session_id);
        let mut data = JsonObject::new();
        data.insert("sessionId".to_string(), json!(session_id));
        data.insert("stopped".to_string(), json!(existed));
        let mut evidence = JsonObject::new();
        evidence.insert("releasedBuffers".to_string(), json!(existed));
        evidence.insert("nativeRuntime".to_string(), json!("rust"));
        success(tool, started_at, data, evidence)
    }

    pub(super) fn observe_wait_for(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let condition = args
            .get("condition")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if !matches!(
            condition,
            "text_present"
                | "text_absent"
                | "image_present"
                | "image_absent"
                | "frame_changed"
                | "uia_present"
                | "uia_absent"
                | "window_present"
                | "window_absent"
        ) {
            return self.validation_failure(
                tool,
                started_at,
                "observe.waitFor requires a valid condition.",
            );
        }

        let timeout_ms = args
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .unwrap_or(3000)
            .clamp(50, 30000);
        let interval_ms = args
            .get("intervalMs")
            .and_then(Value::as_u64)
            .unwrap_or(200)
            .clamp(50, 2000);
        let min_change_ratio = args
            .get("minChangeRatio")
            .and_then(Value::as_f64)
            .unwrap_or(0.01)
            .clamp(0.0001, 1.0);
        let channel_threshold = args
            .get("channelThreshold")
            .and_then(Value::as_u64)
            .unwrap_or(16)
            .clamp(1, 255) as u8;

        let mut query = args
            .get("query")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if let Some(hash) = args
            .get("windowHandleHash")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            && !query.contains_key("windowHandleHash")
        {
            query.insert("windowHandleHash".to_string(), json!(hash));
        }
        let window_hash = query
            .get("windowHandleHash")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        let start_inst = Instant::now();
        let deadline = start_inst + Duration::from_millis(timeout_ms);
        let mut attempts: u64 = 0;

        if condition == "frame_changed" {
            if window_hash.is_empty() {
                return self.validation_failure(
                    tool,
                    started_at,
                    "observe.waitFor(condition=frame_changed) requires windowHandleHash.",
                );
            }
            #[cfg(windows)]
            {
                let baseline = match screenshot::capture_window_rgba(&window_hash) {
                    Ok(frame) => frame,
                    Err(err) => {
                        return self.windows_provider_failure(
                            tool,
                            started_at,
                            &err,
                            "Ensure windowHandleHash refers to a live, non-minimized window.",
                        );
                    }
                };
                loop {
                    let now = Instant::now();
                    if now >= deadline {
                        break;
                    }
                    let remaining = deadline.saturating_duration_since(now);
                    std::thread::sleep(Duration::from_millis(interval_ms).min(remaining));
                    attempts += 1;
                    let current = match screenshot::capture_window_rgba(&window_hash) {
                        Ok(frame) => frame,
                        Err(err) => {
                            return self.windows_provider_failure(
                                tool,
                                started_at,
                                &err,
                                "Target window became unavailable while waiting for frame change.",
                            );
                        }
                    };
                    let resized = current.width != baseline.width || current.height != baseline.height;
                    let diff = if resized {
                        vision::FrameDiff {
                            changed_pixels: (current.width as u64) * (current.height as u64),
                            sampled_pixels: (current.width as u64) * (current.height as u64),
                            changed_ratio: 1.0,
                            mean_abs_diff: 255.0,
                            changed_bounds: Some((0, 0, current.width, current.height)),
                        }
                    } else {
                        vision::compute_frame_diff(
                            &baseline.rgba,
                            &current.rgba,
                            current.width,
                            current.height,
                            channel_threshold,
                        )
                    };
                    if resized || diff.changed_ratio >= min_change_ratio {
                        let mut data = JsonObject::new();
                        data.insert("condition".to_string(), json!(condition));
                        data.insert("matched".to_string(), json!(true));
                        data.insert("attempts".to_string(), json!(attempts));
                        data.insert("elapsedMs".to_string(), json!(start_inst.elapsed().as_millis() as u64));
                        data.insert("resized".to_string(), json!(resized));
                        data.insert("captureRoute".to_string(), json!(current.route));
                        let mut diff_obj = JsonObject::new();
                        diff_obj.insert("changedPixels".to_string(), json!(diff.changed_pixels));
                        diff_obj.insert("sampledPixels".to_string(), json!(diff.sampled_pixels));
                        diff_obj.insert("changedRatio".to_string(), json!(diff.changed_ratio));
                        diff_obj.insert("meanAbsDiff".to_string(), json!(diff.mean_abs_diff));
                        if let Some((bx, by, bw, bh)) = diff.changed_bounds {
                            diff_obj.insert(
                                "changedBounds".to_string(),
                                Value::Object(bounds_object(
                                    bx as i32,
                                    by as i32,
                                    (bx + bw) as i32,
                                    (by + bh) as i32,
                                )),
                            );
                        }
                        data.insert("diff".to_string(), Value::Object(diff_obj));
                        let mut ev = JsonObject::new();
                        ev.insert("backgroundSafe".to_string(), json!(true));
                        ev.insert("captureRoute".to_string(), json!(current.route));
                        ev.insert("nativeRuntime".to_string(), json!("rust"));
                        return success(tool, started_at, data, ev);
                    }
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
            loop {
                attempts += 1;
                let matched_payload: Option<JsonObject> = match condition {
                    "text_present" => match ocr::ocr_find_in_window(&query) {
                        Ok(p) => Some(p),
                        Err(err) if err.code == "target_not_found" => None,
                        Err(err) => {
                            return self.windows_provider_failure(
                                tool,
                                started_at,
                                &err,
                                "Verify windowHandleHash and query.text for text_present.",
                            );
                        }
                    },
                    "text_absent" => match ocr::ocr_find_in_window(&query) {
                        Ok(_) => None,
                        Err(err) if err.code == "target_not_found" => Some(JsonObject::new()),
                        Err(err) => {
                            return self.windows_provider_failure(
                                tool,
                                started_at,
                                &err,
                                "Verify windowHandleHash and query.text for text_absent.",
                            );
                        }
                    },
                    "image_present" => match vision::image_find_in_window(&query) {
                        Ok(p) => Some(p),
                        Err(err) if err.code == "target_not_found" => None,
                        Err(err) => {
                            return self.windows_provider_failure(
                                tool,
                                started_at,
                                &err,
                                "Verify windowHandleHash and template query for image_present.",
                            );
                        }
                    },
                    "image_absent" => match vision::image_find_in_window(&query) {
                        Ok(_) => None,
                        Err(err) if err.code == "target_not_found" => Some(JsonObject::new()),
                        Err(err) => {
                            return self.windows_provider_failure(
                                tool,
                                started_at,
                                &err,
                                "Verify windowHandleHash and template query for image_absent.",
                            );
                        }
                    },
                    "uia_present" => match uia::uia_find(&query, interval_ms.min(800)) {
                        Ok(p) => Some(p),
                        Err(err) if err.code == "target_not_found" => None,
                        Err(err) => {
                            return self.windows_provider_failure(
                                tool,
                                started_at,
                                &err,
                                "Verify UIA query for uia_present.",
                            );
                        }
                    },
                    "uia_absent" => match uia::uia_find(&query, interval_ms.min(800)) {
                        Ok(_) => None,
                        Err(err) if err.code == "target_not_found" => Some(JsonObject::new()),
                        Err(err) => {
                            return self.windows_provider_failure(
                                tool,
                                started_at,
                                &err,
                                "Verify UIA query for uia_absent.",
                            );
                        }
                    },
                    "window_present" | "window_absent" => {
                        let found_win = find_matching_window(&query);
                        match (condition, found_win) {
                            ("window_present", Some(win)) => {
                                let mut p = JsonObject::new();
                                p.insert("window".to_string(), Value::Object(win));
                                Some(p)
                            }
                            ("window_absent", None) => Some(JsonObject::new()),
                            _ => None,
                        }
                    }
                    _ => None,
                };

                if let Some(payload) = matched_payload {
                    let mut data = JsonObject::new();
                    data.insert("condition".to_string(), json!(condition));
                    data.insert("matched".to_string(), json!(true));
                    data.insert("attempts".to_string(), json!(attempts));
                    data.insert(
                        "elapsedMs".to_string(),
                        json!(start_inst.elapsed().as_millis() as u64),
                    );
                    if let Some(target) = payload.get("target").and_then(Value::as_object).cloned() {
                        if let Some(tid) = target.get("targetId").and_then(Value::as_str) {
                            self.set_target(tid.to_string(), target.clone());
                            data.insert("targetId".to_string(), json!(tid));
                        }
                        data.insert("target".to_string(), Value::Object(target));
                    }
                    if let Some(win) = payload.get("window") {
                        data.insert("window".to_string(), win.clone());
                    }
                    if let Some(score) = payload.get("score") {
                        data.insert("score".to_string(), score.clone());
                    }
                    if let Some(cr) = payload.get("captureRoute") {
                        data.insert("captureRoute".to_string(), cr.clone());
                    }
                    let mut ev = JsonObject::new();
                    ev.insert("backgroundSafe".to_string(), json!(true));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    return success(tool, started_at, data, ev);
                }

                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                let remaining = deadline.saturating_duration_since(now);
                std::thread::sleep(Duration::from_millis(interval_ms).min(remaining));
            }
        }

        let mut ev = JsonObject::new();
        ev.insert("condition".to_string(), json!(condition));
        ev.insert("attempts".to_string(), json!(attempts));
        ev.insert(
            "elapsedMs".to_string(),
            json!(start_inst.elapsed().as_millis() as u64),
        );
        ev.insert("backgroundSafe".to_string(), json!(true));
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

    pub(super) fn window_isolation(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("inspect")
            .trim();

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
                let timeout_ms = args
                    .get("timeoutMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(150)
                    .clamp(50, 2000);
                let ports: Vec<u16> = args
                    .get("cdpPorts")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_u64)
                            .filter_map(|p| u16::try_from(p).ok())
                            .filter(|&p| p > 0)
                            .take(16)
                            .collect()
                    })
                    .filter(|v: &Vec<u16>| !v.is_empty())
                    .unwrap_or_else(|| vec![9222, 9223, 9229, 9333]);
                let endpoints = dom::discover_loopback_cdp_endpoints(
                    &ports,
                    Duration::from_millis(timeout_ms),
                );
                let mut data = JsonObject::new();
                data.insert("action".to_string(), json!("discover_cdp"));
                data.insert("probedPorts".to_string(), json!(ports));
                data.insert("count".to_string(), json!(endpoints.len()));
                data.insert(
                    "endpoints".to_string(),
                    Value::Array(endpoints.into_iter().map(Value::Object).collect()),
                );
                let mut ev = JsonObject::new();
                ev.insert("loopbackOnly".to_string(), json!(true));
                ev.insert("backgroundSafe".to_string(), json!(true));
                ev.insert("nonIntrusive".to_string(), json!(true));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                success(tool, started_at, data, ev)
            }
            "inspect" => {
                let window_hash = args
                    .get("windowHandleHash")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty());
                match window::window_isolation_inspect(window_hash) {
                    Ok(mut data) => {
                        data.insert("action".to_string(), json!("inspect"));
                        let mut ev = JsonObject::new();
                        ev.insert("backgroundSafe".to_string(), json!(true));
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
                    .filter(|s| !s.trim().is_empty())
                else {
                    return self.validation_failure(
                        tool,
                        started_at,
                        "window.isolation(action=move_to_desktop) requires windowHandleHash.",
                    );
                };
                let Some(desktop_id) = args
                    .get("desktopId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                else {
                    return self.validation_failure(
                        tool,
                        started_at,
                        "window.isolation(action=move_to_desktop) requires desktopId.",
                    );
                };
                match window::window_move_to_virtual_desktop(window_hash, desktop_id) {
                    Ok(mut data) => {
                        data.insert("action".to_string(), json!("move_to_desktop"));
                        let mut ev = JsonObject::new();
                        ev.insert("backgroundSafe".to_string(), json!(true));
                        ev.insert("nativeRuntime".to_string(), json!("rust"));
                        success(tool, started_at, data, ev)
                    }
                    Err(err) => self.windows_provider_failure(
                        tool,
                        started_at,
                        &err,
                        "Verify desktopId UUID and note that Windows restricts cross-process MoveWindowToDesktop.",
                    ),
                }
            }
            _ => self.validation_failure(
                tool,
                started_at,
                "window.isolation action must be inspect, capability_matrix, discover_cdp, or move_to_desktop.",
            ),
        }
    }
}

fn find_matching_window(query: &JsonObject) -> Option<JsonObject> {
    let list = window::window_list(200, true).ok()?;
    let windows = list.get("windows").and_then(Value::as_array)?;
    let target_hash = query.get("windowHandleHash").and_then(Value::as_str);
    let title_contains = query
        .get("titleContains")
        .and_then(Value::as_str)
        .map(|s| s.to_ascii_lowercase());
    let class_name = query.get("className").and_then(Value::as_str);
    let process_name = query
        .get("processName")
        .and_then(Value::as_str)
        .map(|s| s.to_ascii_lowercase());

    for item in windows {
        let Some(obj) = item.as_object() else {
            continue;
        };
        if let Some(h) = target_hash
            && obj
                .get("windowHandleHash")
                .or_else(|| obj.get("handleHash"))
                .and_then(Value::as_str)
                != Some(h)
        {
            continue;
        }
        if let Some(ref needle) = title_contains {
            let title = obj
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            if !title.contains(needle.as_str()) {
                continue;
            }
        }
        if let Some(cls) = class_name
            && obj.get("className").and_then(Value::as_str) != Some(cls)
        {
            continue;
        }
        if let Some(ref proc_needle) = process_name {
            let proc_actual = obj
                .get("processName")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            if proc_actual != *proc_needle {
                continue;
            }
        }
        return Some(obj.clone());
    }
    None
}

fn collect_lightweight_window_summary(limit: usize) -> Vec<JsonObject> {
    let Ok(list) = window::window_list(limit, false) else {
        return Vec::new();
    };
    let Some(windows) = list.get("windows").and_then(Value::as_array) else {
        return Vec::new();
    };
    windows
        .iter()
        .filter_map(Value::as_object)
        .map(|w| {
            let mut summary = JsonObject::new();
            if let Some(h) = w
                .get("windowHandleHash")
                .or_else(|| w.get("handleHash"))
            {
                summary.insert("windowHandleHash".to_string(), h.clone());
            }
            for key in [
                "title",
                "processName",
                "className",
                "uiFramework",
                "minimized",
                "bounds",
            ] {
                if let Some(v) = w.get(key) {
                    summary.insert(key.to_string(), v.clone());
                }
            }
            summary
        })
        .collect()
}

fn current_active_window_hash() -> Option<String> {
    let active = window::window_active().ok()?;
    active
        .get("window")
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
    prev_active: Option<&str>,
    curr_active: Option<&str>,
    now: i64,
) -> Vec<JsonObject> {
    let mut events = Vec::new();

    if prev_active != curr_active {
        let mut ev = JsonObject::new();
        ev.insert("type".to_string(), json!("active_window_changed"));
        ev.insert("timestampMs".to_string(), json!(now));
        ev.insert("previousWindowHandleHash".to_string(), json!(prev_active));
        ev.insert("windowHandleHash".to_string(), json!(curr_active));
        events.push(ev);
    }

    let prev_map: HashMap<&str, &JsonObject> = prev
        .iter()
        .filter_map(|w| {
            w.get("windowHandleHash")
                .and_then(Value::as_str)
                .map(|h| (h, w))
        })
        .collect();
    let curr_map: HashMap<&str, &JsonObject> = curr
        .iter()
        .filter_map(|w| {
            w.get("windowHandleHash")
                .and_then(Value::as_str)
                .map(|h| (h, w))
        })
        .collect();

    for (hash, curr_w) in &curr_map {
        match prev_map.get(hash) {
            None => {
                let mut ev = JsonObject::new();
                ev.insert("type".to_string(), json!("window_opened"));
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
                if prev_w.get("bounds") != curr_w.get("bounds") {
                    let mut ev = JsonObject::new();
                    ev.insert("type".to_string(), json!("window_bounds_changed"));
                    ev.insert("timestampMs".to_string(), json!(now));
                    ev.insert("windowHandleHash".to_string(), json!(hash));
                    ev.insert("bounds".to_string(), curr_w.get("bounds").cloned().unwrap_or(Value::Null));
                    events.push(ev);
                }
            }
        }
    }

    for (hash, prev_w) in &prev_map {
        if !curr_map.contains_key(hash) {
            let mut ev = JsonObject::new();
            ev.insert("type".to_string(), json!("window_closed"));
            ev.insert("timestampMs".to_string(), json!(now));
            ev.insert("windowHandleHash".to_string(), json!(hash));
            if let Some(t) = prev_w.get("title") {
                ev.insert("title".to_string(), t.clone());
            }
            events.push(ev);
        }
    }

    events
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let events = diff_window_summaries(&prev, &curr, Some("h1"), Some("h3"), 12345);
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
    }
}
