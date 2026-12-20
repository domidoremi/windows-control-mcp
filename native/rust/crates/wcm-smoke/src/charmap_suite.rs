//! Explicit application acceptance; this suite never runs in the default tests.

#[cfg(any(windows, test))]
use serde_json::{Value, json};
#[cfg(any(windows, test))]
use wcm_core::providers::vision::DecodedRgba;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CharmapScenario {
    #[default]
    Full,
    CaptureWake,
    Semantic,
    Background,
}

impl CharmapScenario {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "full" => Ok(Self::Full),
            "capture-wake" => Ok(Self::CaptureWake),
            "semantic" => Ok(Self::Semantic),
            "background" => Ok(Self::Background),
            _ => Err("--scenario requires full, capture-wake, semantic or background".into()),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::CaptureWake => "capture-wake",
            Self::Semantic => "semantic",
            Self::Background => "background",
        }
    }

    #[cfg(any(windows, test))]
    fn interaction_modes(self) -> &'static [&'static str] {
        match self {
            Self::Full => &["semantic", "background"],
            Self::CaptureWake => &[],
            Self::Semantic => &["semantic"],
            Self::Background => &["background"],
        }
    }

    #[cfg(any(windows, test))]
    fn includes_wake(self) -> bool {
        matches!(self, Self::Full | Self::CaptureWake)
    }

    #[cfg(any(windows, test))]
    fn verification_scope(self) -> &'static str {
        match self {
            Self::Full => "owned_charmap_advanced_view_checkbox_occlusion_and_explicit_wake",
            Self::CaptureWake => "owned_charmap_occlusion_and_explicit_wake",
            Self::Semantic => "owned_charmap_occluded_semantic_checkbox",
            Self::Background => "owned_charmap_occluded_background_checkbox",
        }
    }
}

#[cfg(any(windows, test))]
fn compare_occluded_frame(
    before: &DecodedRgba,
    after: &DecodedRgba,
    before_route: &str,
    after_route: &str,
) -> Value {
    if before_route != after_route || (before.width, before.height) != (after.width, after.height) {
        return json!({"expectedResultVerified":false,"comparisonSkippedReason":"capture_route_or_dimensions_changed"});
    }
    let mut matching = 0_u64;
    let mut dark = 0_u64;
    let mut light = 0_u64;
    let mut occluder = 0_u64;
    let pixels = before.rgba.as_chunks::<4>().0;
    for (old, new) in pixels.iter().zip(after.rgba.as_chunks::<4>().0) {
        if old[..3]
            .iter()
            .zip(&new[..3])
            .all(|(a, b)| a.abs_diff(*b) <= 4)
        {
            matching += 1;
        }
        if old[..3].iter().all(|&c| c < 80) {
            dark += 1;
        }
        if old[..3].iter().all(|&c| c > 180) {
            light += 1;
        }
        if new[0].abs_diff(220) <= 4 && new[1].abs_diff(20) <= 4 && new[2].abs_diff(180) <= 4 {
            occluder += 1;
        }
    }
    let count = pixels.len() as u64;
    // A stable empty frame or the solid occluder cannot satisfy this application check.
    let verified = count > 0
        && dark >= 256
        && light >= 256
        && matching * 100 >= count * 98
        && occluder * 100 < count;
    json!({"expectedResultVerified":verified,"matchingPixels":matching,"sampledPixels":count,
        "baselineDarkPixels":dark,"baselineLightPixels":light,"occluderColorPixels":occluder,
        "verificationScope":"owned_charmap_same_route_baseline_content",
        "applicationRedrawVerified":false})
}

#[cfg(any(windows, test))]
pub(crate) fn native_session_preserved(before: &Value, after: &Value) -> bool {
    // Compare every field from session_snapshot, including the last-input tick.
    before == after
        && before["threadDpiRestored"] == true
        && before["errors"].as_array().is_some_and(Vec::is_empty)
        && before["foregroundRaw"]
            .as_i64()
            .is_some_and(|hwnd| hwnd != 0)
        && before["foregroundHandleHash"]
            .as_str()
            .is_some_and(|hash| !hash.is_empty())
        && before["cursor"]["x"].is_i64()
        && before["cursor"]["y"].is_i64()
        && before["lastInputTick"].is_u64()
}

#[cfg(any(windows, test))]
pub(crate) fn startup_session_preserved(
    before: &Value,
    observations: &[Value],
    after: &Value,
) -> bool {
    !observations.is_empty()
        && native_session_preserved(before, after)
        && observations
            .iter()
            .all(|read| native_session_preserved(before, &read["session"]))
}

#[cfg(any(windows, test))]
fn quiet_window(samples: &[Value], required_ms: u64, budget_ms: u64) -> Result<bool, &'static str> {
    let last = samples.last().ok_or("missing session sample")?;
    let elapsed = last["elapsedMs"].as_u64().ok_or("missing sample time")?;
    let current = &last["session"];
    if !native_session_preserved(current, current) {
        return Err("incomplete session sample");
    }
    let since = samples
        .iter()
        .rev()
        .take_while(|sample| native_session_preserved(current, &sample["session"]))
        .last()
        .and_then(|sample| sample["elapsedMs"].as_u64())
        .ok_or("missing initial sample time")?;
    if elapsed <= budget_ms && elapsed.saturating_sub(since) >= required_ms {
        Ok(true)
    } else if elapsed >= budget_ms {
        Err("session did not settle before deadline")
    } else {
        Ok(false)
    }
}

#[cfg(any(windows, test))]
fn operation_session_preserved(before: &Value, after: &Value, result: &Value) -> bool {
    let endpoints_match = |report: &Value| {
        native_session_preserved(before, &report["sessionBefore"])
            && native_session_preserved(before, &report["sessionAfter"])
    };
    if !native_session_preserved(before, after) {
        return false;
    }
    // Compare hidden startup against the outer launch endpoints too. Later reads
    // repeat those samples as history, not observations of the current operation.
    match result["operation"].as_str() {
        Some("show_noactivate") => {
            endpoints_match(result)
                && result["before"]["startupObservations"]
                    .as_array()
                    .is_some_and(|samples| startup_session_preserved(before, samples, after))
        }
        Some("minimize_noactivate") => endpoints_match(result),
        _ if result.get("restoreAdvancedView").is_some() => {
            endpoints_match(result) && endpoints_match(&result["restoreAdvancedView"]["Ok"])
        }
        _ => true,
    }
}

#[cfg(windows)]
mod imp {
    use std::thread;
    use std::time::{Duration, Instant};

    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use wcm_core::providers::vision::decode_png_bytes;

    use super::*;
    use crate::charmap_occluder::OwnedOccluder;
    use crate::charmap_process::{CharmapProcess, session_snapshot};
    use crate::fixture_process::FixtureRuntime;
    use crate::mcp_client::{McpStdioClient, cleanup_complete};
    use crate::suites::{
        CoreSmokeOptions, SmokeReport, SmokeStep, fixture_session_step, initialized_server_info,
        structured_content,
    };

    fn step(steps: &mut Vec<SmokeStep>, name: &str, ok: bool, started: Instant, detail: Value) {
        steps.push(SmokeStep {
            name: name.to_string(),
            ok,
            duration_ms: started.elapsed().as_millis(),
            detail: Some(detail),
        });
    }

    fn wait_for_quiet(
        steps: &mut Vec<SmokeStep>,
        stage: &str,
        required_ms: u64,
        startup: bool,
    ) -> Result<(), String> {
        let started = Instant::now();
        let mut samples = Vec::new();
        let result = loop {
            let session = session_snapshot();
            samples.push(json!({"elapsedMs":started.elapsed().as_millis(),"session":session}));
            // Only the pre-launch check can wait out activity. Once the application
            // starts, a changed sample ends acceptance instead of moving the baseline.
            if !startup && !native_session_preserved(&samples[0]["session"], &session) {
                break Err("session changed or incomplete during acceptance");
            }
            match quiet_window(&samples, required_ms, 5000) {
                Ok(false) => thread::sleep(Duration::from_millis(50)),
                Ok(true) => break Ok(()),
                Err(error) => break Err(error),
            }
        };
        step(
            steps,
            &format!("{stage}.quiet"),
            result.is_ok(),
            started,
            json!({
                "requiredQuietMs":required_ms,"deadlineMs":5000,"sessionSamples":samples,
                "error":result.err(),"dispatched":false,"verified":false,
                "strictSessionAcceptancePerformed":false,
            }),
        );
        result.map_err(|error| format!("{stage}: {error}"))
    }

    fn native_operation(
        steps: &mut Vec<SmokeStep>,
        name: &str,
        operation: impl FnOnce() -> Result<Value, String>,
    ) -> Result<Value, String> {
        let started = Instant::now();
        let before = session_snapshot();
        let result = operation();
        let after = session_snapshot();
        let preserved =
            operation_session_preserved(&before, &after, result.as_ref().unwrap_or(&Value::Null));
        step(
            steps,
            name,
            result.is_ok() && preserved,
            started,
            json!({"result":result.as_ref().ok(),
            "error":result.as_ref().err(),"sessionBefore":before,"sessionAfter":after,
            "endpointChecksPassed":preserved,"strictSessionAcceptancePerformed":false}),
        );
        let value = result?;
        if !preserved {
            return Err(format!(
                "session samples changed or incomplete during {name}"
            ));
        }
        Ok(value)
    }

    fn call(
        client: &mut McpStdioClient,
        steps: &mut Vec<SmokeStep>,
        stage: &str,
        tool: &str,
        args: Value,
    ) -> Result<Value, String> {
        let started = Instant::now();
        let before = session_snapshot();
        let response = client.tools_call(tool, args);
        let after = session_snapshot();
        let content = response
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|response| structured_content(response, stage).cloned());
        let mut retained = content.as_ref().ok().cloned();
        if let Some(content) = retained.as_mut() {
            for section in ["data", "summary", "evidence"] {
                if let Some(object) = content[section].as_object_mut() {
                    object.remove("pngBase64");
                }
            }
        }
        let ok = content.as_ref().is_ok_and(|content| content["ok"] == true);
        let preserved = native_session_preserved(&before, &after);
        step(
            steps,
            stage,
            ok && preserved,
            started,
            json!({"providerReceipt":retained,"transportError":content.as_ref().err(),
            "sessionBefore":before,"sessionAfter":after,
            "endpointChecksPassed":preserved,"strictSessionAcceptancePerformed":false}),
        );
        let content = content?;
        let session = fixture_session_step(stage, &content);
        let safe = session.ok && preserved;
        steps.push(session);
        if !ok {
            return Err(format!(
                "{stage} provider failure: {}; degradedReason={}; sessionConfirmed={safe}",
                content["error"], content["evidence"]["degradedReason"]
            ));
        }
        if !safe {
            return Err(format!("session preservation unconfirmed during {stage}"));
        }
        Ok(content)
    }

    fn capture(
        client: &mut McpStdioClient,
        steps: &mut Vec<SmokeStep>,
        stage: &str,
        hash: &str,
        strategy: &str,
    ) -> Result<(DecodedRgba, String), String> {
        let content = call(
            client,
            steps,
            stage,
            "screenshot.capture",
            json!({"windowHandleHash":hash,
            "includePixels":true,"captureCursor":false,"minimizedStrategy":strategy,"evidenceLevel":"standard"}),
        )?;
        let data = &content["data"];
        if data["captureReliable"] != true
            || data["windowHandleHash"] != hash
            || data["captureOutputDelivered"] != true
            || !matches!(data["route"].as_str(), Some("wgc-d3d11" | "print-window"))
        {
            return Err(format!("{stage} did not deliver a reliable target frame"));
        }
        let png = STANDARD
            .decode(data["pngBase64"].as_str().ok_or("missing inline PNG")?)
            .map_err(|error| format!("decode application PNG Base64: {error}"))?;
        let frame = decode_png_bytes(&png)
            .map_err(|error| format!("decode application PNG: {}", error.message))?;
        if data["width"].as_u64() != Some(u64::from(frame.width))
            || data["height"].as_u64() != Some(u64::from(frame.height))
        {
            return Err("application PNG dimensions do not match receipt".into());
        }
        for field in [
            "captureAttempted",
            "captureProduced",
            "captureFrameReadbackCompleted",
            "captureOutputDelivered",
        ] {
            if data[field] != true {
                return Err(format!("{stage} did not complete native stage {field}"));
            }
        }
        if strategy == "background_wake" {
            let wake_confirmed = ["data", "evidence"].iter().all(|section| {
                let wake = &content[section];
                [
                    "minimizedWakeAttempted",
                    "minimizedWakeApplied",
                    "wokeFromMinimized",
                    "zOrderLowered",
                    "wakeTargetIdentityMatched",
                    "wakeForegroundPreserved",
                    "wakeCursorPreserved",
                ]
                .iter()
                .all(|field| wake[field] == true)
                    && wake["minimizedStrategy"] == "background_wake"
                    && wake["wakeSettledMinimized"] == false
                    && matches!(
                        wake["wakeSettledZOrder"]["boundary"].as_str(),
                        Some("absolute_bottom" | "immediate_shell_predecessor")
                    )
            });
            if !wake_confirmed {
                return Err(format!(
                    "{stage} did not confirm the settled nonactivating wake boundary"
                ));
            }
        }
        Ok((
            frame,
            data["route"]
                .as_str()
                .ok_or("missing capture route")?
                .to_string(),
        ))
    }

    fn expect_state(
        app: &CharmapProcess,
        expected: i64,
        steps: &mut Vec<SmokeStep>,
        name: &str,
        dispatch_session: &Value,
    ) -> Result<(), String> {
        let started = Instant::now();
        let mut samples = Vec::new();
        let mut sessions = Vec::new();
        let result = (|| {
            loop {
                let state = app.read_state()?;
                sessions.push(session_snapshot());
                let matches = state["checkboxCheckState"] == expected
                    && state["advancedControlsVisible"] == (expected == 1)
                    && state["identityMatched"] == true
                    && state["windowMinimized"] == false;
                samples.push(state);
                if matches {
                    return Ok(());
                }
                if started.elapsed() >= Duration::from_secs(3) {
                    return Err(
                        "expected native checkbox/layout state was not observed".to_string()
                    );
                }
                thread::sleep(Duration::from_millis(50));
            }
        })();
        let after = session_snapshot();
        let preserved = native_session_preserved(dispatch_session, &after)
            && sessions
                .iter()
                .all(|sample| native_session_preserved(dispatch_session, sample));
        step(
            steps,
            name,
            result.is_ok() && preserved,
            started,
            json!({"nativeSamples":samples,"readbackMethod":"BM_GETCHECK_and_IsWindowVisible",
            "expectedCheckboxState":expected,"expectedResultVerified":result.is_ok(),"error":result.as_ref().err(),
            "providerVerified":false,"verificationScope":"owned_charmap_advanced_view_checkbox_and_layout",
            "sessionBeforeDispatch":dispatch_session,"sessionSamples":sessions,"sessionAfter":after,"endpointChecksPassed":preserved,
            "strictSessionAcceptancePerformed":false}),
        );
        result?;
        if !preserved {
            return Err(format!("session endpoints changed during {name}"));
        }
        Ok(())
    }

    fn interact(
        client: &mut McpStdioClient,
        app: &CharmapProcess,
        steps: &mut Vec<SmokeStep>,
        mode: &str,
        stage: &str,
    ) -> Result<(), String> {
        wait_for_quiet(steps, stage, 500, false)?;
        let state = app.read_state()?;
        let before = state["checkboxCheckState"]
            .as_i64()
            .ok_or("missing checkbox state")?;
        if !matches!(before, 0 | 1)
            || state["identityMatched"] != true
            || state["windowMinimized"] != false
        {
            return Err("application state is not eligible for an interaction".into());
        }
        let hash = state["windowHandleHash"]
            .as_str()
            .ok_or("missing window hash")?;
        let mut wait_query = json!({"windowHandleHash":hash,"automationId":"119","controlType":"CheckBox"});
        let args = if mode == "semantic" {
            let resolved = call(
                client,
                steps,
                &format!("{stage}.resolve"),
                "target.resolve",
                json!({"kind":"uia",
                "query":{"windowHandleHash":hash,"automationId":"119","controlType":"CheckBox"},"timeoutMs":1000,"evidenceLevel":"standard"}),
            )?;
            let target = &resolved["data"]["target"];
            if target["windowHandleHash"] != hash
                || target["automationId"] != "119"
                || target["controlType"] != "CheckBox"
                || !target["supportedPatterns"]
                    .as_array()
                    .is_some_and(|patterns| patterns.iter().any(|p| p == "Toggle"))
            {
                return Err("resolved application checkbox identity/pattern differs".into());
            }
            let runtime_id = target["runtimeIdHash"].as_str().filter(|id| !id.is_empty())
                .ok_or("resolved checkbox has no runtime ID")?;
            wait_query["runtimeIdHash"] = json!(runtime_id);
            json!({"action":"click","executionMode":"semantic","targetId":target["targetId"],"timeoutMs":1000,"evidenceLevel":"standard"})
        } else {
            let bounds = &state["checkboxBounds"];
            let center = |offset: &str, extent: &str| -> Result<i64, String> {
                Ok(bounds[offset].as_i64().ok_or("missing physical offset")?
                    + bounds[extent].as_i64().ok_or("missing physical extent")? / 2)
            };
            json!({"action":"click","executionMode":"background","windowHandleHash":hash,
                "x":center("left","width")?,"y":center("top","height")?,"coordSpace":"screen",
                "verifyVisualChange":true,"timeoutMs":1000,"evidenceLevel":"standard"})
        };
        let dispatch_session = session_snapshot();
        let receipt = call(client, steps, stage, "action.interact", args);
        // A failed session check or missing reply cannot establish that no action ran.
        // Observe the intended state before returning the original call failure; never replay.
        let observed = expect_state(
            app,
            1 - before,
            steps,
            &format!("{stage}.expected-state"),
            &dispatch_session,
        );
        let receipt = receipt?;
        let data = &receipt["data"];
        let acknowledged = ["data", "evidence"].iter().all(|section| {
            receipt[section]["dispatched"] == true
                && receipt[section]["dispatchStage"] == "acknowledged"
                && receipt[section]["verified"] == false
                && receipt[section]["fallbackAttempted"] == false
        });
        let target_matches = if mode == "semantic" {
            data["lastDispatchPrimitive"] == "TogglePattern.Toggle"
        } else {
            data["resolvedChildHash"] == state["checkboxHash"]
        };
        if !acknowledged || !target_matches {
            return Err("interaction dispatch or checkbox destination was not confirmed".into());
        }
        observed?;

        // This is a new read-only observation after the independent native oracle.
        // Keep the original dispatch receipt and its immediate readback unchanged.
        let expected = if before == 0 { "on" } else { "off" };
        let native_session = if mode == "background" {
            let started = call(
                client, steps, &format!("{stage}.state-wait.start"), "observe.start",
                json!({"windowHandleHash":hash,"includeUiaEvents":true,"includeWindowSummary":false,"ttlMs":10000,"evidenceLevel":"standard"}),
            )?;
            Some(started["data"]["sessionId"].as_str().ok_or("native state wait has no session ID")?.to_string())
        } else {
            None
        };
        let mut wait_args = json!({
            "condition":"uia_toggle_state","expectedToggleState":expected,"query":wait_query,
            "timeoutMs":5000,"intervalMs":100,"evidenceLevel":"standard",
        });
        if let Some(session_id) = &native_session {
            wait_args["sessionId"] = json!(session_id);
            wait_args["eventFallbackMs"] = json!(2000);
        }
        let waited = call(client, steps, &format!("{stage}.state-wait"), "observe.waitFor", wait_args);
        let stopped = if let Some(session_id) = &native_session {
            call(
                client, steps, &format!("{stage}.state-wait.stop"), "observe.stop",
                json!({"sessionId":session_id,"evidenceLevel":"standard"}),
            ).map(|_| ())
        } else {
            Ok(())
        };
        let waited = waited?;
        stopped?;
        let condition_verified = ["data", "evidence"].iter().all(|section| {
            let payload = &waited[section];
            payload["conditionVerified"] == true
                && payload["toggleState"] == expected
                && payload["expectedToggleState"] == expected
                && payload["uiaStateIdentityMatched"] == true
                && payload["toggleStateObservation"]["readCompleted"] == true
                && payload["dispatched"] == false
                && payload["verified"] == false
                && payload["captureAttempted"] == false
                && payload["minimizedWakeAttempted"] == false
                && payload.get("visualChangeObserved") == Some(&Value::Null)
        }) && waited["data"]["target"]["windowHandleHash"] == hash
            && waited["data"]["target"]["automationId"] == "119"
            && waited["data"]["target"]["controlType"] == "CheckBox"
            && waited["data"]["waitRoute"] == if native_session.is_some() {
                "uia-native-events-with-periodic-recheck"
            } else {
                "interval-polling"
            };
        step(
            steps, &format!("{stage}.state-wait.expected-result"), condition_verified, Instant::now(),
            json!({"conditionVerified":condition_verified,"expectedToggleState":expected,
                "verificationScope":"read_only_toggle_state_after_native_oracle","originalDispatchReceiptRetained":true,
                "providerVerified":false,"actionCauseEstablished":false}),
        );
        if !condition_verified {
            return Err("independent UIA toggle state wait was not verified".into());
        }
        Ok(())
    }

    pub fn run_charmap_scenario(
        options: CoreSmokeOptions,
        scenario: CharmapScenario,
    ) -> Result<SmokeReport, String> {
        if options.server_bin.is_none() {
            return Err("charmap requires --server-bin pointing to an already built server".into());
        }
        let started = Instant::now();
        let mut steps = Vec::new();
        step(
            &mut steps,
            "application.acceptance-scope",
            true,
            Instant::now(),
            json!({"selectedScenario":scenario.as_str(),
                "fullSuiteRequested":scenario == CharmapScenario::Full,
                "plannedInteractionModes":scenario.interaction_modes(),
                "minimizationPlanned":scenario.includes_wake(),
                "expectedResultVerified":false,
                "arbitraryApplicationCompatibilityVerified":false}),
        );
        let mut runtime = FixtureRuntime::planned()?;
        runtime.prepare()?;
        let runtime_dir = runtime.path().to_string_lossy().into_owned();
        let mut client = None;
        let mut app = None;
        let mut occluder = None;
        let mut stage = "initialize";
        let mut server_desc = String::new();
        let outcome = (|| -> Result<(), String> {
            let server = client.insert(McpStdioClient::spawn(
                options.root.as_deref(),
                options.server_bin.as_deref(),
                &[
                    ("WINDOWS_CONTROL_MCP_PROFILE", "desktop-auto"),
                    ("WINDOWS_CONTROL_MCP_ENABLE_AUDIT", "0"),
                    ("WINDOWS_CONTROL_MCP_RUNTIME_DIR", &runtime_dir),
                ],
            )?);
            server_desc.clone_from(&server.server_desc);
            let t0 = Instant::now();
            let response = server.initialize()?;
            step(
                &mut steps,
                stage,
                true,
                t0,
                initialized_server_info(&response)?,
            );
            stage = "application.ready";
            wait_for_quiet(&mut steps, stage, 500, true)?;
            native_operation(&mut steps, stage, || {
                app.insert(CharmapProcess::spawn()?).show_noactivate()
            })?;
            let application = app.as_ref().ok_or("owned application unavailable")?;
            let initial = application.read_state()?;
            let hash = initial["windowHandleHash"]
                .as_str()
                .ok_or("missing owned application hash")?;
            stage = "application.capture.baseline";
            let (before, before_route) = capture(server, &mut steps, stage, hash, "report_only")?;
            stage = "application.occlusion";
            native_operation(&mut steps, stage, || {
                let cover = occluder.insert(OwnedOccluder::create(application.window_handle())?);
                cover.evidence()
            })?;
            let cover = occluder
                .as_ref()
                .ok_or("occluder unavailable")?
                .evidence()?;
            if cover["targetContainedByOccluder"] != true
                || cover["occluderImmediatelyAboveTarget"] != true
                || cover["occluderVisible"] != true
                || cover["targetVisible"] != true
                || cover["paintApiFailureObserved"] != false
            {
                return Err("application occlusion was not independently confirmed".into());
            }
            // The screenshot limiter measures completed captures.
            stage = "application.capture.occluded";
            wait_for_quiet(&mut steps, stage, 1000, false)?;
            let (after, after_route) = capture(server, &mut steps, stage, hash, "report_only")?;
            let result = compare_occluded_frame(&before, &after, &before_route, &after_route);
            let verified = result["expectedResultVerified"] == true;
            step(
                &mut steps,
                "application.capture.expected-content",
                verified,
                Instant::now(),
                result,
            );
            if !verified {
                return Err("occluded frame did not preserve the target baseline content".into());
            }

            for mode in scenario.interaction_modes() {
                stage = if *mode == "semantic" {
                    "application.semantic.click"
                } else {
                    "application.background.click"
                };
                interact(server, application, &mut steps, mode, stage)?;
            }

            if scenario.includes_wake() {
                // The clicks may change focus rendering even when they restore the checkbox value.
                // Wake compares with the immediately preceding application state, at the same threshold.
                stage = "application.capture.before-minimize";
                wait_for_quiet(&mut steps, stage, 1000, false)?;
                let (before_minimize, before_minimize_route) =
                    capture(server, &mut steps, stage, hash, "report_only")?;
                step(
                    &mut steps,
                    "application.capture.interaction-difference",
                    true,
                    Instant::now(),
                    json!({
                        "initialBaselineComparison":compare_occluded_frame(&before, &before_minimize, &before_route, &before_minimize_route),
                        "observationOnly":true,"causeEstablished":false,
                    }),
                );
                stage = "application.minimize";
                native_operation(&mut steps, stage, || application.minimize_noactivate())?;
                let minimized = application.read_state()?;
                if minimized["windowMinimized"] != true {
                    return Err("application did not become minimized".into());
                }
                stage = "application.minimized.report-only";
                wait_for_quiet(&mut steps, stage, 1000, false)?;
                let report = call(
                    server,
                    &mut steps,
                    stage,
                    "screenshot.capture",
                    json!({"windowHandleHash":hash,
                    "includePixels":true,"captureCursor":false,"minimizedStrategy":"report_only","evidenceLevel":"standard"}),
                );
                let still = native_operation(&mut steps, "application.minimized.native-state", || {
                    application.read_state()
                });
                let report = report?;
                let still = still?;
                let report_only = report["data"]["captureProduced"] == false
                    && report["data"]["captureReliable"] == false
                    && report["data"]["minimizedWakeAttempted"] == false
                    && report["data"]["minimizedWakeApplied"] == false
                    && still["windowMinimized"] == true;
                step(
                    &mut steps,
                    "application.minimized.expected-state",
                    report_only,
                    Instant::now(),
                    json!({
                    "nativeState":still,"expectedResultVerified":report_only,"verificationScope":"minimized_report_only_preserves_state"}),
                );
                if !report_only {
                    return Err(
                        "report_only did not preserve the minimized application boundary".into(),
                    );
                }
                stage = "application.minimized.background-wake";
                wait_for_quiet(&mut steps, stage, 1000, false)?;
                let restored = capture(server, &mut steps, stage, hash, "background_wake");
                let state = native_operation(&mut steps, "application.restored.native-state", || {
                    application.read_state()
                });
                let (restored, restored_route) = restored?;
                let state = state?;
                let content = compare_occluded_frame(
                    &before_minimize,
                    &restored,
                    &before_minimize_route,
                    &restored_route,
                );
                let woke = state["windowMinimized"] == false
                    && state["identityMatched"] == true
                    && content["expectedResultVerified"] == true;
                step(
                    &mut steps,
                    "application.restored.expected-content",
                    woke,
                    Instant::now(),
                    json!({
                    "nativeState":state,"frameComparison":content,"expectedResultVerified":woke,
                    "interactionWhileMinimizedVerified":false}),
                );
                if !woke {
                    return Err("restored application state or target content was not verified".into());
                }
                for mode in scenario.interaction_modes() {
                    stage = if *mode == "semantic" {
                        "application.restored.semantic.click"
                    } else {
                        "application.restored.background.click"
                    };
                    interact(server, application, &mut steps, mode, stage)?;
                }
            }
            step(
                &mut steps,
                "application.expected-result",
                true,
                Instant::now(),
                json!({
                "realApplicationAcceptancePerformed":true,"expectedResultVerified":true,
                "selectedScenario":scenario.as_str(),
                "fullSuiteAcceptancePerformed":scenario == CharmapScenario::Full,
                "verificationScope":scenario.verification_scope(),
                "providerVerified":false,"strictSessionAcceptancePerformed":false,
                "interactionWhileMinimizedVerified":false,"arbitraryApplicationCompatibilityVerified":false}),
            );
            Ok(())
        })();
        if let Err(error) = outcome {
            step(
                &mut steps,
                "application.failure",
                false,
                Instant::now(),
                json!({"failureStage":stage,"error":error,
                "selectedScenario":scenario.as_str(),"fullSuiteAcceptancePerformed":false,
                "expectedResultVerified":false,"strictSessionAcceptancePerformed":false,
                "interactionWhileMinimizedVerified":false}),
            );
        }
        // Release the capture consumer before destroying its windows.
        let mut mcp_closed = true;
        if let Some(server) = &mut client {
            let t0 = Instant::now();
            let report = server.finish_report();
            mcp_closed = cleanup_complete(&report);
            step(&mut steps, "mcp.shutdown", mcp_closed, t0, report);
            if !mcp_closed && let Some(report) = server.recheck_shutdown() {
                mcp_closed = cleanup_complete(&report);
                step(
                    &mut steps,
                    "mcp.shutdown.recheck",
                    mcp_closed,
                    Instant::now(),
                    report,
                );
            }
        }
        let mut windows_closed = true;
        if let Some(cover) = &mut occluder {
            let t0 = Instant::now();
            let before = session_snapshot();
            let report = cover.finish();
            let after = session_snapshot();
            windows_closed = report.is_ok();
            step(
                &mut steps,
                "occluder.shutdown",
                windows_closed && native_session_preserved(&before, &after),
                t0,
                json!({"result":report.as_ref().ok(),"error":report.as_ref().err(),"sessionBefore":before,"sessionAfter":after}),
            );
        }
        if let Some(application) = &mut app {
            let t0 = Instant::now();
            let before = session_snapshot();
            let report = application.finish();
            let after = session_snapshot();
            windows_closed &= report.is_ok();
            let preserved = operation_session_preserved(
                &before,
                &after,
                report.as_ref().unwrap_or(&Value::Null),
            );
            step(
                &mut steps,
                "application.shutdown",
                report.is_ok() && preserved,
                t0,
                json!({"result":report.as_ref().ok(),"error":report.as_ref().err(),"sessionBefore":before,"sessionAfter":after,
                    "endpointChecksPassed":preserved,"strictSessionAcceptancePerformed":false}),
            );
        }
        let t0 = Instant::now();
        let cleanup = runtime.finish(mcp_closed && windows_closed);
        step(
            &mut steps,
            "runtime.cleanup",
            cleanup.is_ok(),
            t0,
            json!({"result":cleanup.as_ref().ok(),"error":cleanup.as_ref().err()}),
        );
        Ok(SmokeReport {
            ok: steps.iter().all(|step| step.ok),
            suite: if scenario == CharmapScenario::Full {
                "charmap".to_string()
            } else {
                format!("charmap-{}", scenario.as_str())
            },
            server: server_desc,
            duration_ms: started.elapsed().as_millis(),
            step_count: steps.len(),
            steps,
        })
    }
}

#[cfg(windows)]
pub use imp::run_charmap_scenario;

#[cfg(not(windows))]
pub fn run_charmap_scenario(
    _: crate::suites::CoreSmokeOptions,
    _: CharmapScenario,
) -> Result<crate::suites::SmokeReport, String> {
    Err("charmap application acceptance requires Windows".into())
}

pub fn run_charmap_smoke(
    options: crate::suites::CoreSmokeOptions,
) -> Result<crate::suites::SmokeReport, String> {
    run_charmap_scenario(options, CharmapScenario::Full)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> Value {
        json!({"foregroundRaw":12,"foregroundHandleHash":"fixture","cursor":{"x":-100,"y":30},
            "lastInputTick":300,"threadDpiRestored":true,"errors":[]})
    }

    #[test]
    fn application_rejects_incomplete_samples_and_input_between_identical_endpoints() {
        let sample = session();
        assert!(native_session_preserved(&sample, &sample));
        for key in [
            "foregroundRaw",
            "foregroundHandleHash",
            "cursor",
            "lastInputTick",
            "threadDpiRestored",
        ] {
            let mut missing = sample.clone();
            missing[key] = Value::Null;
            assert!(!native_session_preserved(&missing, &missing), "{key}");
        }
        let mut changed = sample.clone();
        changed["lastInputTick"] = json!(301);
        assert!(!native_session_preserved(&sample, &changed));
    }

    #[test]
    fn application_preflight_requires_a_complete_quiet_interval_before_the_deadline() {
        let sample = session();
        let mut changed = sample.clone();
        changed["lastInputTick"] = json!(301);
        let mut samples = vec![
            json!({"elapsedMs":0,"session":sample}),
            json!({"elapsedMs":490,"session":changed}),
            json!({"elapsedMs":500,"session":sample}),
        ];
        assert_eq!(quiet_window(&samples, 500, 5000), Ok(false));
        samples.push(json!({"elapsedMs":1000,"session":sample}));
        assert_eq!(quiet_window(&samples, 500, 5000), Ok(true));
        samples.push(json!({"elapsedMs":5000,"session":changed}));
        assert!(quiet_window(&samples, 500, 5000).is_err());
        samples.push(json!({"elapsedMs":5500,"session":changed}));
        assert!(quiet_window(&samples, 500, 5000).is_err());
        assert!(quiet_window(&[json!({"elapsedMs":0})], 500, 5000).is_err());
    }

    #[test]
    fn application_rejects_transient_changes_in_startup_and_cleanup_but_not_old_history() {
        let sample = session();
        let mut other = sample.clone();
        other["cursor"]["y"] = json!(35);
        let mut observations = vec![json!({"session":sample}), json!({"session":sample})];
        assert!(startup_session_preserved(&sample, &observations, &sample));
        assert!(!startup_session_preserved(&sample, &[], &sample));
        observations[0]["session"] = other.clone();
        assert!(!startup_session_preserved(&sample, &observations, &sample));
        let mut operation = json!({"operation":"minimize_noactivate",
            "before":{"startupObservations":observations},"sessionBefore":sample,"sessionAfter":sample});
        assert!(operation_session_preserved(&sample, &sample, &operation));
        let mut show = operation.clone();
        show["operation"] = json!("show_noactivate");
        assert!(!operation_session_preserved(&sample, &sample, &show));
        show["before"]["startupObservations"][0]["session"] = sample.clone();
        assert!(operation_session_preserved(&sample, &sample, &show));
        show["before"]["startupObservations"] = Value::Null;
        assert!(!operation_session_preserved(&sample, &sample, &show));
        operation["sessionAfter"] = other.clone();
        assert!(!operation_session_preserved(&sample, &sample, &operation));
        let mut cleanup = json!({"sessionBefore":sample,"sessionAfter":sample,
            "restoreAdvancedView":{"Ok":{"sessionBefore":sample,"sessionAfter":other}}});
        assert!(!operation_session_preserved(&sample, &sample, &cleanup));
        cleanup["restoreAdvancedView"]["Ok"]["sessionAfter"] = sample.clone();
        assert!(operation_session_preserved(&sample, &sample, &cleanup));
    }

    #[test]
    fn focused_application_acceptance_cannot_select_the_full_interaction_sequence() {
        let full = CharmapScenario::default();
        assert_eq!(full, CharmapScenario::Full);
        assert_eq!(full.interaction_modes(), &["semantic", "background"]);
        assert!(full.includes_wake());
        let capture = CharmapScenario::parse("capture-wake").unwrap();
        assert!(capture.interaction_modes().is_empty());
        assert!(capture.includes_wake());
        for (selection, mode) in [("semantic", "semantic"), ("background", "background")] {
            let scenario = CharmapScenario::parse(selection).unwrap();
            assert_eq!(scenario.interaction_modes(), &[mode]);
            assert!(!scenario.includes_wake());
            assert_ne!(scenario.verification_scope(), full.verification_scope());
        }
        assert_ne!(capture.verification_scope(), full.verification_scope());
    }

    #[test]
    fn application_occlusion_check_requires_content_and_a_comparable_target_baseline() {
        let patterned = DecodedRgba {
            width: 32,
            height: 32,
            rgba: [[0, 0, 0, 255].repeat(512), [240, 240, 240, 255].repeat(512)].concat(),
        };
        let white = DecodedRgba {
            width: 32,
            height: 32,
            rgba: [255; 4].repeat(1024),
        };
        let cover = DecodedRgba {
            width: 32,
            height: 32,
            rgba: [220, 20, 180, 255].repeat(1024),
        };
        assert_eq!(
            compare_occluded_frame(&patterned, &patterned, "wgc-d3d11", "wgc-d3d11")["expectedResultVerified"],
            true
        );
        for (before, after, route) in [
            (&white, &white, "wgc-d3d11"),
            (&patterned, &cover, "wgc-d3d11"),
            (&patterned, &patterned, "print-window"),
        ] {
            assert_eq!(
                compare_occluded_frame(before, after, "wgc-d3d11", route)["expectedResultVerified"],
                false
            );
        }
    }
}
