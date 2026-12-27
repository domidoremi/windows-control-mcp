use serde_json::{Value, json};

use crate::providers::ProviderError;
use crate::types::{JsonObject, RuntimeEnv};

pub fn maa_mode(env: &RuntimeEnv) -> &'static str {
    match env
        .get("WINDOWS_CONTROL_MCP_MAA_MODE")
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("mock") => "mock",
        _ => "native",
    }
}

pub fn validate_client_point(x: i32, y: i32, left: i32, top: i32, right: i32, bottom: i32) -> bool {
    if right <= left || bottom <= top {
        return false;
    }
    x >= left && x < right && y >= top && y < bottom
}

/// Legacy convenience helper. Missing or invalid bounds return the origin;
/// native dispatch must use the checked result instead of this fallback.
pub fn center_of_bounds(bounds: Option<&JsonObject>) -> (i32, i32) {
    bounds.and_then(|b| pixel_center(b, true)).unwrap_or_default()
}

fn pixel_center(bounds: &JsonObject, allow_zero_extent: bool) -> Option<(i32, i32)> {
    let axis = |start: &str, extent: &str| -> Option<i32> {
        let max = i64::from(i32::MAX);
        let origin = crate::plan::integral_json_i64(bounds.get(start)?, i64::from(i32::MIN)..=max)?;
        let min = if allow_zero_extent { 0 } else { 1 };
        let size = crate::plan::integral_json_i64(bounds.get(extent)?, min..=max)?;
        // The last included pixel must fit, even if the midpoint alone would fit.
        if origin + size - 1 > max {
            return None;
        }
        i32::try_from(origin + size / 2).ok()
    };
    Some((axis("left", "width")?, axis("top", "height")?))
}

/// Pack already validated signed 16-bit message coordinates.
pub fn make_lparam(x: i32, y: i32) -> isize {
    super::bg_input::pack_lparam_xy(x, y)
}

pub fn make_wheel_wparam(delta: i32) -> usize {
    (((delta as i16 as u16) as u32) << 16) as usize
}

#[cfg(any(windows, test))]
fn scroll_delta(direction: &str, amount: usize) -> Option<(i32, i32)> {
    let magnitude = amount.clamp(1, 20) as i32 * 120;
    match direction.trim().to_ascii_lowercase().as_str() {
        "up" => Some((0, magnitude)),
        "down" => Some((0, -magnitude)),
        // WM_MOUSEHWHEEL: positive values scroll right, negative values scroll left.
        "left" => Some((-magnitude, 0)),
        "right" => Some((magnitude, 0)),
        _ => None,
    }
}

#[cfg(windows)]
mod imp {
    use serde_json::{Value, json};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEWHEEL,
    };

    use super::{make_wheel_wparam, pixel_center, scroll_delta, validate_client_point};
    use crate::providers::action_evidence::{DispatchProgress, observe_action};
    use crate::providers::bg_input::{
        CoordSpace, WindowMessageTarget, attach_message_cleanup_defaults, checked_message_lparam,
    };
    use crate::providers::window::find_window_by_hash;
    use crate::providers::{ProviderError, bounds_object};
    use crate::providers::dpi;
    use crate::types::JsonObject;

    const MK_LBUTTON: usize = 0x0001;

    fn observe_maa(
        target: &JsonObject,
        action: &str,
        operation: impl FnOnce(&mut DispatchProgress) -> Result<JsonObject, ProviderError>,
    ) -> Result<JsonObject, ProviderError> {
        let mut result = observe_action(
            target, "win32-bg-message", "postmessage_queue_ack_only", operation,
        );
        let payload = match &mut result { Ok(payload) => payload, Err(err) => &mut err.payload };
        payload.insert("adapter".to_string(), json!("maa"));
        payload.insert("mode".to_string(), json!("native"));
        payload.insert("action".to_string(), json!(action));
        payload.insert("messageCoordinateUnits".to_string(), json!("physical_pixels"));
        attach_message_cleanup_defaults(payload);
        result
    }

    fn native_maa_target(
        target: &JsonObject,
        action: &str,
    ) -> Result<(HWND, (i32, i32)), ProviderError> {
        let hash = target
            .get("windowHandleHash")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if hash.is_empty() {
            return Err(ProviderError::new(
                "validation_failed",
                format!("Maa native {action} requires a resolved windowHandleHash."),
                JsonObject::new(),
            ));
        }
        let is_point = target.get("kind").and_then(Value::as_str) == Some("point");
        let Some(center) = target.get("bounds").and_then(Value::as_object)
            .and_then(|bounds| pixel_center(bounds, is_point))
        else {
            return Err(ProviderError::new(
                "validation_failed",
                "Maa requires integer screen bounds in i32 pixels. Only point targets may have zero width or height.",
                JsonObject::from_iter([("degradedReason".into(), json!("maa_target_bounds_invalid"))]),
            ));
        };
        let Some(hwnd) = find_window_by_hash(hash) else {
            return Err(ProviderError::new(
                "target_not_found",
                "Maa native target window is no longer available.",
                JsonObject::new(),
            ));
        };
        Ok((hwnd, center))
    }

    pub fn native_maa_click(target: &JsonObject) -> Result<JsonObject, ProviderError> {
        observe_maa(target, "click", |dispatch| {
            native_maa_click_dispatch(target, dispatch)
        })
    }

    fn native_maa_click_dispatch(
        target: &JsonObject,
        dispatch: &mut DispatchProgress,
    ) -> Result<JsonObject, ProviderError> {
        let (hwnd, (sx, sy)) = native_maa_target(target, "click")?;
        let receiver = WindowMessageTarget::new(hwnd)?;
        let (cx, cy) = physical_maa_client_point(hwnd, sx, sy)?;
        let lparam = checked_message_lparam(cx, cy, CoordSpace::Client)?;
        // Preserve the legacy top-level receiver and two-message click contract.
        let mut out = receiver.post_messages(dispatch, &[
            (WM_LBUTTONDOWN, MK_LBUTTON, lparam), (WM_LBUTTONUP, 0, lparam),
        ])?;
        out.insert("win32Message".to_string(), json!("PostMessageW"));
        out.insert("point".to_string(), json!({ "x": sx, "y": sy }));
        out.insert("clientPoint".to_string(), json!({ "x": cx, "y": cy }));
        Ok(out)
    }

    fn physical_maa_client_point(hwnd: HWND, sx: i32, sy: i32) -> Result<(i32, i32), ProviderError> {
        let client_rect = dpi::client_rect_in_screen(hwnd).ok_or_else(|| {
            ProviderError::unavailable("Physical client bounds query failed for Maa native click target")
        })?;
        let (cx, cy) = dpi::screen_to_client_point(hwnd, sx, sy).ok_or_else(|| {
            ProviderError::unavailable("Physical ScreenToClient query failed for Maa native click target")
        })?;
        if !validate_client_point(
            sx,
            sy,
            client_rect.left,
            client_rect.top,
            client_rect.right,
            client_rect.bottom,
        ) {
            let mut ev = JsonObject::new();
            ev.insert("mode".to_string(), json!("native"));
            ev.insert("action".to_string(), json!("click"));
            ev.insert("point".to_string(), json!({ "x": sx, "y": sy }));
            ev.insert("clientPoint".to_string(), json!({ "x": cx, "y": cy }));
            ev.insert(
                "clientBounds".to_string(),
                Value::Object(bounds_object(
                    0,
                    0,
                    client_rect.right.saturating_sub(client_rect.left),
                    client_rect.bottom.saturating_sub(client_rect.top),
                )),
            );
            return Err(ProviderError::new(
                "validation_failed",
                "Maa native click point falls outside the target window client area.",
                ev,
            ));
        }

        Ok((cx, cy))
    }

    pub fn native_maa_scroll(
        target: &JsonObject,
        direction: &str,
        amount: usize,
    ) -> Result<JsonObject, ProviderError> {
        observe_maa(target, "scroll", |dispatch| {
            native_maa_scroll_dispatch(target, direction, amount, dispatch)
        })
    }

    fn native_maa_scroll_dispatch(
        target: &JsonObject,
        direction: &str,
        amount: usize,
        dispatch: &mut DispatchProgress,
    ) -> Result<JsonObject, ProviderError> {
        let (hwnd, (sx, sy)) = native_maa_target(target, "scroll")?;
        let receiver = WindowMessageTarget::new(hwnd)?;
        let steps = amount.clamp(1, 20) as i32;
        let (dx, dy) = scroll_delta(direction, amount).ok_or_else(|| ProviderError::new(
            "validation_failed",
            format!("Unsupported Maa native scroll direction: {direction}"),
            JsonObject::new(),
        ))?;
        let msg = if dx != 0 { WM_MOUSEHWHEEL } else { WM_MOUSEWHEEL };
        let delta = if msg == WM_MOUSEHWHEEL { dx } else { dy };
        // WM_MOUSEWHEEL / WM_MOUSEHWHEEL keep screen coordinates in lParam!
        let lparam = checked_message_lparam(sx, sy, CoordSpace::Screen)?;
        let mut out = receiver.post_messages(dispatch, &[(msg, make_wheel_wparam(delta), lparam)])?;
        out.insert("direction".to_string(), json!(direction));
        out.insert("amount".to_string(), json!(steps));
        out.insert("win32Message".to_string(), json!("PostMessageW"));
        out.insert("wheelDelta".to_string(), json!({ "dx": dx, "dy": dy }));
        Ok(out)
    }

    #[cfg(test)]
    mod dpi_tests {
        use super::*;
        use windows::Win32::UI::HiDpi::{
            AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT,
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, DPI_AWARENESS_CONTEXT_UNAWARE,
            GetThreadDpiAwarenessContext, SetThreadDpiAwarenessContext,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, GetWindowInfo, WINDOWINFO, WS_EX_NOACTIVATE,
            WS_OVERLAPPEDWINDOW,
        };
        use windows::core::w;

        struct Host(DPI_AWARENESS_CONTEXT);
        impl Drop for Host {
            fn drop(&mut self) {
                let _ = unsafe { SetThreadDpiAwarenessContext(self.0) };
            }
        }
        struct Window(HWND);
        impl Drop for Window {
            fn drop(&mut self) {
                let _ = unsafe { DestroyWindow(self.0) };
            }
        }

        #[test]
        fn physical_maa_boundary_accepts_the_last_client_row_for_mixed_dpi_hosts() {
            let previous = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_UNAWARE) };
            assert!(!previous.0.is_null());
            let _host = Host(previous);
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_NOACTIVATE, w!("STATIC"), w!("WCM hidden Maa geometry"),
                    WS_OVERLAPPEDWINDOW, 100, 100, 400, 300, None, None, None, None,
                )
            }.unwrap();
            let _window = Window(hwnd);
            let previous = unsafe {
                SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            };
            assert!(!previous.0.is_null());
            let mut info = WINDOWINFO {
                cbSize: std::mem::size_of::<WINDOWINFO>() as u32, ..Default::default()
            };
            unsafe { GetWindowInfo(hwnd, &mut info) }.unwrap();
            assert!(!unsafe { SetThreadDpiAwarenessContext(previous) }.0.is_null());
            let client = info.rcClient;
            let last = (client.left + 5, client.bottom - 1);
            assert_eq!(physical_maa_client_point(hwnd, last.0, last.1).unwrap(),
                (5, client.bottom - client.top - 1));
            let outside = physical_maa_client_point(hwnd, last.0, client.bottom).unwrap_err();
            assert_eq!(outside.code, "validation_failed");
            assert_eq!(outside.payload["clientPoint"]["y"], json!(client.bottom - client.top));
            assert_eq!(outside.payload["clientBounds"]["height"], json!(client.bottom - client.top));
            assert!(unsafe {
                AreDpiAwarenessContextsEqual(
                    GetThreadDpiAwarenessContext(), DPI_AWARENESS_CONTEXT_UNAWARE,
                )
            }.as_bool());
            eprintln!(
                "Maa DPI boundary fixture: physicalClient={client:?}, lastRowAccepted={last:?}; \
                 outsideRowRejected=true; hostContextRestored=true; hidden=true; dispatched=false; \
                 realApplicationAcceptancePerformed=false",
            );
        }
    }
}

#[cfg(windows)]
pub use imp::{native_maa_click, native_maa_scroll};

#[cfg(not(windows))]
pub fn native_maa_click(target: &JsonObject) -> Result<JsonObject, ProviderError> {
    super::action_evidence::observe_action(target, "win32-bg-message", "postmessage_queue_ack_only", |_| {
        Err(ProviderError::unavailable(
            "Maa native Win32 provider is only available on Windows.",
        ))
    })
}

#[cfg(not(windows))]
pub fn native_maa_scroll(
    target: &JsonObject,
    _direction: &str,
    _amount: usize,
) -> Result<JsonObject, ProviderError> {
    super::action_evidence::observe_action(target, "win32-bg-message", "postmessage_queue_ack_only", |_| {
        Err(ProviderError::unavailable(
            "Maa native Win32 provider is only available on Windows.",
        ))
    })
}

#[derive(Debug, Clone)]
pub struct ValidatedMaaArgs {
    pub pipeline: JsonObject,
    pub dry_run: bool,
    pub execute: bool,
    pub window_handle_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaaValidationError {
    pub input_path: String,
    pub message: String,
}

pub fn validate_maa_run_args(
    args: &JsonObject,
    env: &RuntimeEnv,
) -> Result<ValidatedMaaArgs, MaaValidationError> {
    let Some(pipeline) = args.get("pipeline").and_then(Value::as_object) else {
        return Err(MaaValidationError {
            input_path: "$.pipeline".to_string(),
            message: "maa.run requires a pipeline object.".to_string(),
        });
    };
    for (node_key, node_val) in pipeline {
        let Some(node_obj) = node_val.as_object() else {
            return Err(MaaValidationError {
                input_path: format!("$.pipeline.{node_key}"),
                message: format!("maa.run pipeline node '{node_key}' must be an object."),
            });
        };
        if let Some(act_val) = node_obj.get("action")
            && !act_val.is_string()
        {
            return Err(MaaValidationError {
                input_path: format!("$.pipeline.{node_key}.action"),
                message: format!("maa.run pipeline node '{node_key}' action must be a string."),
            });
        }
    }
    let dry_run = match args.get("dryRun") {
        None => true,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => {
            return Err(MaaValidationError {
                input_path: "$.dryRun".to_string(),
                message: "maa.run.dryRun must be a boolean.".to_string(),
            });
        }
    };
    let execute = match args.get("execute") {
        None => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => {
            return Err(MaaValidationError {
                input_path: "$.execute".to_string(),
                message: "maa.run.execute must be a boolean.".to_string(),
            });
        }
    };
    let window_handle_hash = match args.get("windowHandleHash") {
        None => String::new(),
        Some(Value::String(raw)) => raw.trim().to_string(),
        Some(_) => {
            return Err(MaaValidationError {
                input_path: "$.windowHandleHash".to_string(),
                message: "maa.run.windowHandleHash must be a string.".to_string(),
            });
        }
    };
    if let Some(reason_val) = args.get("reason")
        && !reason_val.is_string()
    {
        return Err(MaaValidationError {
            input_path: "$.reason".to_string(),
            message: "maa.run.reason must be a string.".to_string(),
        });
    }
    if let Some(ack_val) = args.get("acknowledgeIntrusive")
        && !ack_val.is_boolean()
    {
        return Err(MaaValidationError {
            input_path: "$.acknowledgeIntrusive".to_string(),
            message: "maa.run.acknowledgeIntrusive must be a boolean.".to_string(),
        });
    }
    if let Some(impacts_val) = args.get("expectedImpact") {
        let Some(items) = impacts_val.as_array() else {
            return Err(MaaValidationError {
                input_path: "$.expectedImpact".to_string(),
                message: "maa.run.expectedImpact must be an array of strings.".to_string(),
            });
        };
        for (idx, item) in items.iter().enumerate() {
            if !item.is_string() {
                return Err(MaaValidationError {
                    input_path: format!("$.expectedImpact[{idx}]"),
                    message: "maa.run.expectedImpact items must be strings.".to_string(),
                });
            }
        }
    }
    let mode = maa_mode(env);
    if !dry_run && execute && mode != "mock" && window_handle_hash.is_empty() {
        return Err(MaaValidationError {
            input_path: "$.windowHandleHash".to_string(),
            message: "maa.run execution in native mode requires windowHandleHash.".to_string(),
        });
    }
    Ok(ValidatedMaaArgs {
        pipeline: pipeline.clone(),
        dry_run,
        execute,
        window_handle_hash,
    })
}

pub fn maa_run_pipeline(args: &JsonObject, env: &RuntimeEnv) -> Result<JsonObject, ProviderError> {
    let ValidatedMaaArgs {
        pipeline,
        dry_run,
        execute,
        ..
    } = match validate_maa_run_args(args, env) {
        Ok(validated) => validated,
        Err(err) => {
            let mut ev = JsonObject::new();
            ev.insert("inputPath".to_string(), json!(err.input_path));
            ev.insert("pipelineExecuted".to_string(), json!(false));
            ev.insert("dispatched".to_string(), json!(false));
            ev.insert("verified".to_string(), json!(false));
            return Err(ProviderError::new("validation_failed", err.message, ev));
        }
    };
    let mode = maa_mode(env);
    let blocked_actions: Vec<String> = pipeline
        .iter()
        .filter_map(|(k, v)| {
            let act = v.get("action").and_then(Value::as_str).unwrap_or("");
            if matches!(act, "Command" | "Shell" | "StartApp" | "StopApp") {
                Some(format!("{k}:{act}"))
            } else {
                None
            }
        })
        .collect();
    let mut out = JsonObject::new();
    out.insert("mode".to_string(), json!(mode));
    out.insert("blockedActions".to_string(), json!(blocked_actions));
    out.insert("pipelineExecuted".to_string(), json!(false));
    out.insert("dispatched".to_string(), json!(false));
    out.insert("verified".to_string(), json!(false));
    if !blocked_actions.is_empty() {
        return Err(ProviderError::new(
            "permission_boundary",
            "Maa pipeline contains blocked unsafe actions.",
            out,
        ));
    }
    // Native click and scroll are separate primitives, not a pipeline executor.
    let execution_requested = !dry_run && execute;
    if execution_requested && mode != "mock" {
        out.insert("degradedReason".into(), json!("maa_pipeline_execution_unavailable"));
        return Err(ProviderError::new(
            "provider_unavailable",
            "This runtime can scan a Maa pipeline but cannot execute it natively.",
            out,
        ));
    }
    out.insert("ok".to_string(), json!(true));
    out.insert("provider".to_string(), json!("maa"));
    out.insert("dryRun".to_string(), json!(dry_run));
    out.insert("execute".to_string(), json!(execution_requested));
    out.insert("simulated".to_string(), json!(execution_requested && mode == "mock"));
    out.insert("actionCount".to_string(), json!(pipeline.len()));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_delta_matches_win32_horizontal_and_vertical_directions() {
        assert_eq!(scroll_delta("left", 1), Some((-120, 0)));
        assert_eq!(scroll_delta("right", 1), Some((120, 0)));
        assert_eq!(scroll_delta("up", 1), Some((0, 120)));
        assert_eq!(scroll_delta("down", 1), Some((0, -120)));
        assert_eq!(scroll_delta(" RIGHT ", 100), Some((2400, 0)));
        assert_eq!(scroll_delta("left", 0), Some((-120, 0)));
        assert_eq!(scroll_delta("invalid", 1), None);
    }

    #[cfg(windows)]
    #[test]
    fn unresolved_native_target_fails_before_posting_any_message() {
        let target = JsonObject::new();
        for result in [native_maa_click(&target), native_maa_scroll(&target, "left", 1)] {
            let err = result.unwrap_err();
            assert_eq!(err.payload["route"], json!("win32-bg-message"));
            assert_eq!(err.payload["dispatched"], json!(false));
            assert_eq!(err.payload["partialDispatchPossible"], json!(false));
            assert_eq!(err.payload["dispatchPrimitiveAttempts"], json!(0));
            assert_eq!(err.payload["verified"], json!(false));
            assert!(err.payload.contains_key("foregroundPreserved"));
            assert!(err.payload.contains_key("cursorPreserved"));
        }
    }

    #[test]
    fn validate_client_point_enforces_rect_boundaries() {
        assert!(validate_client_point(0, 0, 0, 0, 100, 100));
        assert!(validate_client_point(99, 99, 0, 0, 100, 100));
        assert!(!validate_client_point(-1, 50, 0, 0, 100, 100));
        assert!(!validate_client_point(100, 50, 0, 0, 100, 100));
        assert!(!validate_client_point(50, 100, 0, 0, 100, 100));
        // Negative-origin multi-monitor client rect
        assert!(validate_client_point(-500, -100, -1920, -1080, 0, 0));
        assert!(!validate_client_point(1, -100, -1920, -1080, 0, 0));
    }

    #[test]
    fn maa_center_selects_an_interior_pixel_on_both_sides_of_the_origin() {
        for (left, top, width, height, expected) in [
            (10, 20, 1, 1, (10, 20)),
            (10, -20, 5, 7, (12, -17)),
            (-4, -3, 5, 1, (-2, -3)),
            (i32::MAX, i32::MIN, 1, 1, (i32::MAX, i32::MIN)),
        ] {
            let bounds = json!({ "left":left, "top":top, "width":width, "height":height });
            assert_eq!(center_of_bounds(bounds.as_object()), expected, "{bounds}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn maa_legacy_actions_reject_invalid_bounds_without_dispatch() {
        let runtime = crate::Runtime::new(RuntimeEnv::new());
        let valid = json!({ "left": -10.0, "top": 8, "width": 3, "height": 1 });
        let mut missing = valid.clone();
        missing.as_object_mut().unwrap().remove("top");
        for bounds in [
            Value::Null,
            missing,
            json!({ "left":0, "top":0, "width":0, "height":1 }),
            json!({ "left":0, "top":0, "width":1, "height":-1 }),
            json!({ "left":1.5, "top":0, "width":1, "height":1 }),
            json!({ "left":0, "top":"0", "width":1, "height":1 }),
            json!({ "left":0, "top":0, "width":u64::MAX, "height":1 }),
            json!({ "left":0, "top":i32::MAX, "width":1, "height":2 }),
        ] {
            runtime.set_target("invalid", json!({
                "route":"maa", "windowHandleHash":"not-a-window", "bounds":bounds,
            }).as_object().unwrap().clone());
            for (tool, args) in [
                ("action.click", json!({ "targetId":"invalid" })),
                ("action.scroll", json!({ "targetId":"invalid", "direction":"right" })),
            ] {
                let result = runtime.run_tool(tool, &args);
                assert_eq!(result["error"]["code"], "validation_failed", "{tool}: {bounds}");
                let ev = &result["evidence"];
                assert_eq!(ev["degradedReason"], "maa_target_bounds_invalid");
                assert_eq!(ev["adapter"], "maa");
                assert_eq!(ev["dispatchPrimitiveAttempts"], 0);
                assert_eq!(ev["dispatched"], false);
                assert_eq!(ev["partialDispatchPossible"], false);
                assert_eq!(ev["verified"], false);
            }
        }
        for (kind, bounds) in [
            ("window-region", valid),
            ("point", json!({ "left":12, "top":13, "width":0, "height":0 })),
        ] {
            let target = json!({"kind":kind, "windowHandleHash":"not-a-window", "bounds":bounds});
            let err = native_maa_click(target.as_object().unwrap()).unwrap_err();
            assert_eq!(err.code, "target_not_found", "{target}");
        }
    }

    #[test]
    fn center_of_bounds_and_win32_packing_helpers_work() {
        let mut bounds = JsonObject::new();
        bounds.insert("left".to_string(), json!(10));
        bounds.insert("top".to_string(), json!(20));
        bounds.insert("width".to_string(), json!(100));
        bounds.insert("height".to_string(), json!(40));
        assert_eq!(center_of_bounds(Some(&bounds)), (60, 40));
        assert_eq!(center_of_bounds(None), (0, 0));

        let lparam = make_lparam(320, 240);
        assert_eq!((lparam & 0xffff) as i32, 320);
        assert_eq!(((lparam >> 16) & 0xffff) as i32, 240);
        assert_ne!(make_wheel_wparam(120), 0);
    }

    #[test]
    fn pipeline_scan_and_mock_execution_never_claim_a_real_dispatch() {
        for (mode, dry_run, execute, simulated) in [
            ("native", true, true, false),
            ("native", false, false, false),
            ("mock", false, true, true),
            ("mock", true, true, false),
        ] {
            let mut env = RuntimeEnv::new();
            env.insert("WINDOWS_CONTROL_MCP_MAA_MODE".into(), mode.into());
            let args = json!({
                "pipeline": {"check": {"action": "DoNothing"}},
                "dryRun": dry_run, "execute": execute
            });
            let result = maa_run_pipeline(args.as_object().unwrap(), &env).unwrap();
            assert_eq!(result["mode"], mode);
            assert_eq!(result["actionCount"], 1);
            assert_eq!(result["simulated"], simulated);
            for field in ["pipelineExecuted", "dispatched", "verified"] {
                assert_eq!(result[field], false, "{mode}: {field}");
            }
        }
    }

    #[test]
    fn maa_mode_defaults_to_native_and_respects_env() {
        let env = RuntimeEnv::new();
        assert_eq!(maa_mode(&env), "native");
    }
}
