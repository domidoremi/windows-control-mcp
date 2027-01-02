use serde_json::{Value, json};

use crate::types::JsonObject;

use super::ProviderError;
use super::window::{SessionObservation, SessionSnapshot};

/// Tracks primitive acknowledgements, not application-level outcomes.
#[derive(Default)]
pub(crate) struct DispatchProgress {
    attempts: usize,
    acknowledgements: usize,
    unconfirmed: bool,
    last_primitive: Option<&'static str>,
    message_sequence_completed: bool,
}

impl DispatchProgress {
    pub(crate) fn call<T>(
        &mut self,
        primitive: &'static str,
        failure_may_dispatch: bool,
        operation: impl FnOnce() -> Result<T, ProviderError>,
    ) -> Result<T, ProviderError> {
        self.attempts += 1;
        self.last_primitive = Some(primitive);
        self.message_sequence_completed = false;
        match operation() {
            Ok(value) => {
                self.acknowledgements += 1;
                Ok(value)
            }
            Err(err) => {
                // CDP failures before the command write and explicit pre-mutation
                // responses establish that this primitive did not dispatch.
                self.unconfirmed |= failure_may_dispatch
                    && err.payload.get("cdpRequestWriteAttempted") != Some(&json!(false))
                    && err.payload.get("dispatched") != Some(&json!(false));
                Err(err)
            }
        }
    }

    pub(crate) fn mark_message_sequence_completed(&mut self) {
        self.message_sequence_completed = true;
    }

    pub(super) fn attach(&self, payload: &mut JsonObject, completed: bool, method: &str) {
        let completed = completed || self.message_sequence_completed;
        let dispatched = if completed && self.acknowledgements > 0 && !self.unconfirmed {
            Some(true)
        } else if self.acknowledgements == 0 && !self.unconfirmed {
            Some(false)
        } else {
            None
        };
        let stage = match dispatched {
            Some(true) => "acknowledged",
            Some(false) if self.attempts == 0 => "before_dispatch",
            Some(false) => "not_dispatched",
            None => "partial_or_unconfirmed",
        };
        payload.insert("dispatched".to_string(), json!(dispatched));
        payload.insert("dispatchStage".to_string(), json!(stage));
        payload.insert("dispatchPrimitiveAttempts".to_string(), json!(self.attempts));
        payload.insert(
            "dispatchPrimitiveAcknowledgements".to_string(),
            json!(self.acknowledgements),
        );
        payload.insert("lastDispatchPrimitive".to_string(), json!(self.last_primitive));
        payload.insert("partialDispatchPossible".to_string(), json!(dispatched.is_none()));
        payload.insert("verified".to_string(), json!(false));
        payload.insert("visualChangeObserved".to_string(), Value::Null);
        let method = match self.last_primitive {
            Some("TogglePattern.Toggle") => "uia_toggle_readback",
            Some("ExpandCollapsePattern.Expand" | "ExpandCollapsePattern.Collapse")
                if payload.contains_key("expansionStateAfter") => "uia_expansion_readback",
            Some("SelectionItemPattern.Select") => "uia_selection_readback",
            Some("InvokePattern.Invoke") if payload.contains_key("itemSelectedAfter") => "uia_invoke_selection_observation",
            _ => method,
        };
        payload.insert("verificationMethod".to_string(), json!(method));
        payload.insert("fallbackAttempted".to_string(), json!(false));
        payload.insert("intrusiveFallbackRequired".to_string(), json!(false));
    }
}

pub(crate) fn attach_selection_readback(
    out: &mut JsonObject,
    before: Option<bool>,
    after: Option<bool>,
    acknowledged: bool,
) {
    out.insert("itemSelectedBefore".to_string(), json!(before));
    out.insert("itemSelectedAfter".to_string(), json!(after));
    out.insert("selectionChangeObserved".to_string(), json!(before.zip(after).map(|(a, b)| a != b)));
    out.insert("selectionVerified".to_string(), json!(acknowledged && after == Some(true)));
}

pub(crate) fn minimized_state(hash: Option<&str>) -> Option<bool> {
    #[cfg(windows)]
    {
        hash.and_then(super::window::is_window_minimized)
    }
    #[cfg(not(windows))]
    {
        let _ = hash;
        None
    }
}

pub(crate) fn attach_session(
    payload: &mut JsonObject,
    before: SessionSnapshot,
    after: SessionSnapshot,
    minimized_before: Option<bool>,
    minimized_after: Option<bool>,
) {
    let observation = after.observation_since(before);
    // A message receiver can be a child. Its identity does not invalidate the top-level samples.
    let route_safe = payload.get("dpiContextRestored") != Some(&json!(false))
        && payload.get("targetIdentityMatched") != Some(&json!(false))
        && !payload.get("pendingReleaseCount").and_then(Value::as_u64).is_some_and(|count| count > 0)
        && payload.get("backgroundSafe") != Some(&json!(false));
    observation.attach(payload, route_safe);
    payload.insert(
        "foregroundChanged".to_string(),
        json!(observation.foreground_preserved.map(|preserved| !preserved)),
    );
    payload.insert(
        "pointerMoved".to_string(),
        json!(observation.cursor_preserved.map(|preserved| !preserved)),
    );
    payload.insert("windowMinimizedBefore".to_string(), json!(minimized_before));
    payload.insert("windowMinimizedAfter".to_string(), json!(minimized_after));
    payload.insert(
        "windowStateChanged".to_string(),
        json!(minimized_before.zip(minimized_after).map(|(a, b)| a != b)),
    );
    payload.insert(
        "wokeFromMinimized".to_string(),
        json!(minimized_before.zip(minimized_after).map(|(a, b)| a && !b)),
    );
    // Semantic and legacy compatibility providers do not request a background wake.
    payload.insert("minimizedWakeAttempted".to_string(), json!(false));
}

/// Keep a provider's narrower sampling interval when the router's endpoints differ.
pub(crate) fn retain_provider_observation(
    payload: &mut JsonObject,
    outer: SessionObservation,
    minimized_before: Option<bool>,
    minimized_after: Option<bool>,
) {
    let expected = [
        ("foregroundPreserved", json!(outer.foreground_preserved)),
        ("cursorPreserved", json!(outer.cursor_preserved)),
        ("foregroundChanged", json!(outer.foreground_preserved.map(|preserved| !preserved))),
        ("pointerMoved", json!(outer.cursor_preserved.map(|preserved| !preserved))),
        ("windowMinimizedBefore", json!(minimized_before)),
        ("windowMinimizedAfter", json!(minimized_after)),
    ];
    if !expected.iter().any(|(key, value)| payload.get(*key).is_some_and(|actual| actual != value)) {
        return;
    }
    let mut provider = JsonObject::new();
    for key in [
        "foregroundPreserved", "cursorPreserved", "foregroundChanged", "pointerMoved",
        "backgroundSafe", "sessionObservationReason", "windowMinimizedBefore",
        "windowMinimizedAfter", "windowStateChanged", "wokeFromMinimized",
    ] {
        if let Some(value) = payload.get(key) {
            provider.insert(key.to_string(), value.clone());
        }
    }
    payload.insert("providerObservation".to_string(), Value::Object(provider));
}

pub(crate) fn observe_action(
    target: &JsonObject,
    route: &str,
    method: &str,
    operation: impl FnOnce(&mut DispatchProgress) -> Result<JsonObject, ProviderError>,
) -> Result<JsonObject, ProviderError> {
    let hash = target.get("windowHandleHash").and_then(Value::as_str);
    let before = SessionSnapshot::capture();
    let minimized_before = minimized_state(hash);
    let mut progress = DispatchProgress::default();
    let mut result = operation(&mut progress);
    let minimized_after = minimized_state(hash);
    let after = SessionSnapshot::capture();
    let completed = result.is_ok();
    let payload = match &mut result {
        Ok(payload) => payload,
        Err(err) => {
            err.payload.entry("degradedReason".to_string()).or_insert_with(|| json!(err.code));
            &mut err.payload
        }
    };
    payload.insert("route".to_string(), json!(route));
    progress.attach(payload, completed, method);
    attach_session(payload, before, after, minimized_before, minimized_after);
    result
}

pub(crate) fn copy_dispatch_and_readback(source: &JsonObject, destination: &mut JsonObject) {
    for key in [
        "dispatched", "dispatchStage", "dispatchPrimitiveAttempts", "dispatchPrimitiveAcknowledgements",
        "lastDispatchPrimitive", "partialDispatchPossible",
        "verificationMethod", "valueReadBefore", "valueReadAfter", "valueChangeObserved",
        "expectedValueObserved", "valueVerified", "selectionMatchMode", "selectionSearchScope",
        "rangeValueSetAcknowledged", "rangeValueReadBefore", "rangeValueReadAfter",
        "rangeValueChangeObserved", "expectedRangeValueObserved", "rangeValueVerified",
        "scrollPercentSetAcknowledged", "scrollPercentAlreadyMatched", "scrollPercentChangeObserved",
        "scrollPercentMatched", "scrollPercentVerified", "horizontalScrollPercentMatched", "verticalScrollPercentMatched",
        "itemSelectedBefore", "itemSelectedAfter", "selectionChangeObserved", "selectionVerified",
        "scrollDirection", "scrollPercentBefore", "scrollPercentAfter", "scrollChangeObserved",
        "expectedScrollDirectionObserved", "scrollDirectionVerified",
        "scrollIntoViewAcknowledged", "offscreenBefore", "offscreenAfter", "targetInViewObserved",
        "visibilityChangeObserved", "scrollIntoViewVerified",
        "domTargetMatchedAfter", "viewportIntersectionBefore", "viewportIntersectionAfter",
        "viewportIntersectionChangeObserved",
        "toggleStateBefore", "toggleStateAfter", "toggleChangeObserved", "toggleChangeVerified",
        "expansionStateBefore", "expansionStateAfter", "expectedExpansionState",
        "expectedToggleState", "toggleSetAcknowledged", "toggleStateVerified", "toggleAlreadySatisfied",
        "toggleReadbackSamples", "toggleReadbackMaxSamples", "toggleReadbackBudgetMs",
        "expansionAlreadySatisfied", "expansionSetAcknowledged",
        "expansionChangeObserved", "expansionVerified",
    ] {
        if let Some(value) = source.get(key) {
            destination.insert(key.to_string(), value.clone());
        }
    }
}

pub(crate) fn copy_action_evidence(source: &JsonObject, destination: &mut JsonObject) {
    copy_dispatch_and_readback(source, destination);
    for key in [
        "route", "adapter", "verified", "visualChangeObserved", "fallbackAttempted",
        "intrusiveFallbackRequired", "foregroundPreserved", "cursorPreserved", "foregroundChanged",
        "pointerMoved", "backgroundSafe", "sessionObservationReason", "degradedReason",
        "windowMinimizedBefore", "windowMinimizedAfter", "windowStateChanged", "wokeFromMinimized",
        "minimizedWakeAttempted", "cdpRequestWriteAttempted", "providerObservation",
        "cdpCallTimeoutMs", "cdpCallElapsedMs", "cdpCallDeadlineExceeded",
        "domFocusRequestAttempted", "domFocusResultReceived", "domFocusCallAttempted",
        "domTargetFocused", "domFocusChanged",
        "domHitTestPhase", "domHitTestMatched",
        "cleanupAttempted", "cleanupPrimitiveAttempts", "cleanupPrimitiveAcknowledgements",
        "cleanupDispatchAcknowledged", "pendingReleaseCount", "inputStateVerified", "cleanupErrors",
        "inputEventsRequested", "inputEventsInserted", "keyboardInput", "keyboardForegroundMatched",
        "keyStateSampledCount", "keysObservedDown", "hotkeyKeyCount",
        "cleanupInputEventsRequested", "cleanupInputEventsInserted",
        "inputPath", "noOp", "noOpReason", "button", "deltaX", "deltaY",
        "resolvedChildHash", "win32Message", "win32Error",
        "failedPrimitivePostAttempted", "messagePoint", "messageCoordSpace", "messageCoordinateRange",
        "childHitTestDepth", "childHitTestDepthLimit", "childHitTestTruncated",
        "targetIdentityMatched", "targetIdentityCheckPhase", "targetIdentityScope",
        "messageCoordinateUnits", "messageDpiAwareness", "dpiContextRestored",
        "messageSequenceCompleted", "dpiContextError",
        "desktopId", "moved", "desktopChanged", "expectedDesktopObserved",
        "virtualDesktopBefore", "virtualDesktop", "operation", "hresult",
    ] {
        if let Some(value) = source.get(key) {
            destination.insert(key.to_string(), value.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evidence(progress: &DispatchProgress, completed: bool) -> JsonObject {
        let mut payload = JsonObject::new();
        progress.attach(&mut payload, completed, "test_ack_only");
        payload
    }

    #[test]
    fn pre_dispatch_failure_and_rejected_primitive_are_not_partial() {
        let mut progress = DispatchProgress::default();
        let before = evidence(&progress, false);
        assert_eq!(before["dispatched"], json!(false));
        assert_eq!(before["dispatchStage"], json!("before_dispatch"));
        assert_eq!(before["partialDispatchPossible"], json!(false));
        let _ = progress.call::<()>("PostMessageW", false, || {
            Err(ProviderError::unavailable("queue rejected"))
        });
        let rejected = evidence(&progress, false);
        assert_eq!(rejected["dispatched"], json!(false));
        assert_eq!(rejected["dispatchStage"], json!("not_dispatched"));
        assert_eq!(rejected["dispatchPrimitiveAcknowledgements"], json!(0));
        assert_eq!(rejected["partialDispatchPossible"], json!(false));
    }

    #[test]
    fn acknowledgements_do_not_verify_the_intended_result() {
        let mut progress = DispatchProgress::default();
        progress.call("down", false, || Ok(())).unwrap();
        progress.call("up", false, || Ok(())).unwrap();
        let complete = evidence(&progress, true);
        assert_eq!(complete["dispatched"], json!(true));
        assert_eq!(complete["dispatchPrimitiveAcknowledgements"], json!(2));
        assert_eq!(complete["partialDispatchPossible"], json!(false));
        assert_eq!(complete["verified"], json!(false));
        assert_eq!(complete["visualChangeObserved"], Value::Null);
    }

    #[test]
    fn message_completion_is_owned_by_progress_and_resets_before_a_new_primitive() {
        let mut progress = DispatchProgress::default();
        progress.call("down", false, || Ok(())).unwrap();
        let mut payload = json!({ "messageSequenceCompleted": true }).as_object().cloned().unwrap();
        progress.attach(&mut payload, false, "test_ack_only");
        assert_eq!(payload["dispatched"], Value::Null);
        progress.mark_message_sequence_completed();
        assert_eq!(evidence(&progress, false)["dispatched"], json!(true));
        let _ = progress.call::<()>("next", false, || Err(ProviderError::unavailable("rejected")));
        assert_eq!(evidence(&progress, false)["dispatched"], Value::Null);
        assert_eq!(evidence(&progress, false)["verified"], json!(false));
    }

    #[test]
    fn later_rejection_or_read_failure_retains_prior_acknowledgements() {
        let mut progress = DispatchProgress::default();
        progress.call("expand", true, || Ok(())).unwrap();
        let after_read_failure = evidence(&progress, false);
        assert_eq!(after_read_failure["dispatched"], Value::Null);
        assert_eq!(after_read_failure["partialDispatchPossible"], json!(true));
        let _ = progress.call::<()>("select", false, || {
            Err(ProviderError::unavailable("select rejected"))
        });
        let partial = evidence(&progress, false);
        assert_eq!(partial["dispatchPrimitiveAttempts"], json!(2));
        assert_eq!(partial["dispatchPrimitiveAcknowledgements"], json!(1));
        assert_eq!(partial["lastDispatchPrimitive"], json!("select"));
        assert_eq!(partial["dispatched"], Value::Null);
    }

    #[test]
    fn uncertain_failure_and_known_cdp_pre_write_failure_differ() {
        let mut progress = DispatchProgress::default();
        let _ = progress.call::<()>("Invoke", true, || {
            Err(ProviderError::unavailable("call failed after possible mutation"))
        });
        assert_eq!(evidence(&progress, false)["dispatched"], Value::Null);

        for field in ["cdpRequestWriteAttempted", "dispatched"] {
            let mut progress = DispatchProgress::default();
            let _ = progress.call::<()>("Runtime.evaluate", true, || {
                let mut err = ProviderError::unavailable("command not dispatched");
                err.payload.insert(field.to_string(), json!(false));
                Err(err)
            });
            assert_eq!(evidence(&progress, false)["dispatched"], json!(false));
            assert_eq!(evidence(&progress, false)["partialDispatchPossible"], json!(false));
        }
    }

    #[test]
    fn session_and_minimized_state_are_observed_not_assumed() {
        let before = SessionSnapshot { foreground: Some(11), cursor: Some((1, 2)) };
        let mut payload = JsonObject::new();
        attach_session(&mut payload, before, before, Some(true), Some(false));
        assert_eq!(payload["backgroundSafe"], json!(true));
        assert_eq!(payload["pointerMoved"], json!(false));
        assert_eq!(payload["windowStateChanged"], json!(true));
        assert_eq!(payload["wokeFromMinimized"], json!(true));
        assert_eq!(payload["minimizedWakeAttempted"], json!(false));
        let after = SessionSnapshot { foreground: Some(22), cursor: Some((3, 4)) };
        attach_session(&mut payload, before, after, Some(false), Some(false));
        assert_eq!(payload["foregroundChanged"], json!(true));
        assert_eq!(payload["pointerMoved"], json!(true));
        assert_eq!(payload["backgroundSafe"], json!(false));
        assert_eq!(payload["sessionObservationReason"], json!("user_session_changed_during_operation"));

        let mut missing = JsonObject::new();
        attach_session(&mut missing, SessionSnapshot::default(), before, None, None);
        assert_eq!(missing["foregroundChanged"], Value::Null);
        assert_eq!(missing["pointerMoved"], Value::Null);
        assert_eq!(missing["windowStateChanged"], Value::Null);
        assert_eq!(missing["backgroundSafe"], json!(false));
    }

    #[test]
    fn outer_endpoint_comparison_does_not_erase_a_provider_interval_change() {
        let before = SessionSnapshot { foreground: Some(11), cursor: Some((1, 2)) };
        let after = SessionSnapshot { foreground: Some(11), cursor: Some((3, 4)) };
        let outer = before.observation_since(before);
        let mut payload = JsonObject::new();
        attach_session(&mut payload, before, after, Some(true), Some(false));
        retain_provider_observation(&mut payload, outer, Some(false), Some(false));
        outer.attach(&mut payload, false);
        assert_eq!(payload["cursorPreserved"], json!(true));
        assert_eq!(payload["providerObservation"]["cursorPreserved"], json!(false));
        assert_eq!(payload["providerObservation"]["pointerMoved"], json!(true));
        assert_eq!(payload["providerObservation"]["windowStateChanged"], json!(true));
        assert_eq!(payload["backgroundSafe"], json!(false));

        let mut unchanged = JsonObject::new();
        attach_session(&mut unchanged, before, before, Some(false), Some(false));
        retain_provider_observation(&mut unchanged, outer, Some(false), Some(false));
        assert!(!unchanged.contains_key("providerObservation"));
    }

    #[test]
    fn legacy_action_session_does_not_promote_known_provider_unsafety() {
        let outer = SessionSnapshot { foreground: Some(11), cursor: Some((10, 20)) };
        let mut payload = json!({
            "backgroundSafe": false, "dpiContextRestored": true,
            "sessionObservationReason": "user_session_observation_unavailable",
        }).as_object().unwrap().clone();
        attach_session(&mut payload, outer, outer, Some(false), Some(false));
        println!("legacy-action-safety-probe={}", json!({"payload": payload}));
        assert_eq!(payload["foregroundPreserved"], json!(true));
        assert_eq!(payload["cursorPreserved"], json!(true));
        assert_eq!(payload["backgroundSafe"], json!(false));
        assert_eq!(payload["sessionObservationReason"], json!("user_session_observation_unavailable"));
    }

    #[test]
    fn stable_endpoints_do_not_clear_receiver_or_release_failures() {
        let sample = SessionSnapshot { foreground: Some(11), cursor: Some((10, 20)) };
        for (fields, safe) in [
            (json!({"targetIdentityMatched":false,"pendingReleaseCount":0}), false),
            (json!({"targetIdentityMatched":true,"pendingReleaseCount":1}), false),
            (json!({"pendingReleaseCount":2}), false),
            (json!({"targetIdentityMatched":true,"pendingReleaseCount":0}), true),
        ] {
            let mut payload = fields.as_object().unwrap().clone();
            attach_session(&mut payload, sample, sample, Some(true), Some(false));
            assert_eq!(payload["backgroundSafe"], safe, "{fields}");
            assert_eq!(payload["foregroundPreserved"], true);
            assert_eq!(payload["cursorPreserved"], true);
            assert_eq!(payload["windowMinimizedAfter"], false);
            assert_eq!(payload["windowStateChanged"], true);
        }
    }

    #[test]
    fn message_validation_and_identity_diagnostics_reach_action_evidence() {
        let source = json!({
            "failedPrimitivePostAttempted": false,
            "messagePoint": { "x": 40000, "y": -40000 },
            "messageCoordSpace": "screen",
            "messageCoordinateRange": { "min": -32768, "max": 32767 },
            "targetIdentityMatched": false,
            "targetIdentityCheckPhase": "cleanup",
            "targetIdentityScope": "thread_process",
        }).as_object().cloned().unwrap();
        let mut evidence = JsonObject::new();
        copy_action_evidence(&source, &mut evidence);
        assert_eq!(evidence, source);
    }

    #[test]
    fn range_value_write_evidence_keeps_safe_readback_without_numeric_samples() {
        let source = json!({
            "rangeValueSetAcknowledged":true, "rangeValueReadBefore":"observed",
            "rangeValueReadAfter":"read_failed", "rangeValueChangeObserved":null,
            "expectedRangeValueObserved":null, "rangeValueVerified":false,
            "dispatchPrimitiveAttempts":1, "dispatchPrimitiveAcknowledgements":1,
            "lastDispatchPrimitive":"RangeValuePattern.SetValue", "dispatched":true,
            "verificationMethod":"uia_range_value_readback", "verified":false,
            "targetIdentityMatched":true, "targetIdentityCheckPhase":"after_dispatch",
            "rangeValue":-23.75, "value":42.5, "minimum":-40.0, "maximum":100.0,
            "rangeValues":[{"value":42.5}]
        }).as_object().unwrap().clone();
        for copy in [copy_dispatch_and_readback, copy_action_evidence] {
            let mut evidence = JsonObject::new();
            copy(&source, &mut evidence);
            for key in ["rangeValueSetAcknowledged", "rangeValueReadBefore", "rangeValueReadAfter",
                "rangeValueChangeObserved", "expectedRangeValueObserved", "rangeValueVerified",
                "dispatchPrimitiveAttempts", "dispatchPrimitiveAcknowledgements", "lastDispatchPrimitive",
                "dispatched", "verificationMethod"] {
                assert_eq!(evidence[key], source[key], "{key}");
            }
            for key in ["rangeValue", "value", "minimum", "maximum", "rangeValues"] {
                assert!(!evidence.contains_key(key), "{key}");
            }
        }
    }

    #[test]
    fn desktop_move_readback_and_failed_session_observations_reach_action_evidence() {
        let source = json!({
            "route": "windows-virtual-desktop", "dispatched": true,
            "backgroundSafe": false, "cursorPreserved": false, "foregroundPreserved": true,
            "desktopId": "requested", "moved": true, "desktopChanged": true,
            "expectedDesktopObserved": false, "verified": false,
            "virtualDesktopBefore": { "desktopId": "before" },
            "virtualDesktop": { "desktopId": "different" },
            "operation": "MoveWindowToDesktop", "hresult": "0x80070005",
        }).as_object().cloned().unwrap();
        let mut evidence = JsonObject::new();
        copy_action_evidence(&source, &mut evidence);
        assert_eq!(evidence, source);
    }
}
