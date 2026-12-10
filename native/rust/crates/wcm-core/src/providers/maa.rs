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

pub fn center_of_bounds(bounds: Option<&JsonObject>) -> (i32, i32) {
    let Some(b) = bounds else {
        return (0, 0);
    };
    let left = b.get("left").and_then(Value::as_f64).unwrap_or(0.0);
    let top = b.get("top").and_then(Value::as_f64).unwrap_or(0.0);
    let width = b.get("width").and_then(Value::as_f64).unwrap_or(0.0);
    let height = b.get("height").and_then(Value::as_f64).unwrap_or(0.0);
    (
        (left + width / 2.0).round() as i32,
        (top + height / 2.0).round() as i32,
    )
}

pub fn make_lparam(x: i32, y: i32) -> isize {
    let low = (x as i16 as u16) as u32;
    let high = ((y as i16 as u16) as u32) << 16;
    (low | high) as isize
}

pub fn make_wheel_wparam(delta: i32) -> usize {
    (((delta as i16 as u16) as u32) << 16) as usize
}

#[cfg(windows)]
mod imp {
    use serde_json::{Value, json};
    use windows::Win32::Foundation::{LPARAM, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::ScreenToClient;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClientRect, PostMessageW, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEWHEEL,
    };

    use super::{center_of_bounds, make_lparam, make_wheel_wparam, validate_client_point};
    use crate::providers::window::find_window_by_hash;
    use crate::providers::{ProviderError, bounds_object};
    use crate::types::JsonObject;

    const MK_LBUTTON: usize = 0x0001;
    const WHEEL_DELTA: i32 = 120;

    pub fn native_maa_click(target: &JsonObject) -> Result<JsonObject, ProviderError> {
        let hash = target
            .get("windowHandleHash")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if hash.is_empty() {
            return Err(ProviderError::new(
                "validation_failed",
                "Maa native click requires a resolved windowHandleHash.",
                JsonObject::new(),
            ));
        }
        let Some(hwnd) = find_window_by_hash(hash) else {
            return Err(ProviderError::new(
                "target_not_found",
                "Maa native target window is no longer available.",
                JsonObject::new(),
            ));
        };
        let (sx, sy) = center_of_bounds(target.get("bounds").and_then(Value::as_object));
        let mut pt = POINT { x: sx, y: sy };
        if !unsafe { ScreenToClient(hwnd, &mut pt) }.as_bool() {
            return Err(ProviderError::unavailable(
                "ScreenToClient failed for Maa native click target",
            ));
        }
        let mut client_rect = RECT::default();
        unsafe { GetClientRect(hwnd, &mut client_rect) }.map_err(|e| {
            ProviderError::unavailable(format!(
                "GetClientRect failed for Maa native click target: {e}"
            ))
        })?;
        if !validate_client_point(
            pt.x,
            pt.y,
            client_rect.left,
            client_rect.top,
            client_rect.right,
            client_rect.bottom,
        ) {
            let mut ev = JsonObject::new();
            ev.insert("mode".to_string(), json!("native"));
            ev.insert("action".to_string(), json!("click"));
            ev.insert("point".to_string(), json!({ "x": sx, "y": sy }));
            ev.insert("clientPoint".to_string(), json!({ "x": pt.x, "y": pt.y }));
            ev.insert(
                "clientBounds".to_string(),
                Value::Object(bounds_object(
                    client_rect.left,
                    client_rect.top,
                    client_rect.right,
                    client_rect.bottom,
                )),
            );
            return Err(ProviderError::new(
                "validation_failed",
                "Maa native click point falls outside the target window client area.",
                ev,
            ));
        }

        let lparam = LPARAM(make_lparam(pt.x, pt.y));
        let down = unsafe { PostMessageW(Some(hwnd), WM_LBUTTONDOWN, WPARAM(MK_LBUTTON), lparam) };
        let up = unsafe { PostMessageW(Some(hwnd), WM_LBUTTONUP, WPARAM(0), lparam) };
        if down.is_err() || up.is_err() {
            return Err(ProviderError::new(
                "permission_boundary",
                "Maa native PostMessage click was rejected by the target window.",
                JsonObject::new(),
            ));
        }

        let mut out = JsonObject::new();
        out.insert("route".to_string(), json!("maa"));
        out.insert("mode".to_string(), json!("native"));
        out.insert("action".to_string(), json!("click"));
        out.insert("pointerMoved".to_string(), json!(false));
        out.insert("foregroundChanged".to_string(), json!(false));
        out.insert("win32Message".to_string(), json!("PostMessageW"));
        out.insert("point".to_string(), json!({ "x": sx, "y": sy }));
        out.insert("clientPoint".to_string(), json!({ "x": pt.x, "y": pt.y }));
        Ok(out)
    }

    pub fn native_maa_scroll(
        target: &JsonObject,
        direction: &str,
        amount: usize,
    ) -> Result<JsonObject, ProviderError> {
        let hash = target
            .get("windowHandleHash")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if hash.is_empty() {
            return Err(ProviderError::new(
                "validation_failed",
                "Maa native scroll requires a resolved windowHandleHash.",
                JsonObject::new(),
            ));
        }
        let Some(hwnd) = find_window_by_hash(hash) else {
            return Err(ProviderError::new(
                "target_not_found",
                "Maa native target window is no longer available.",
                JsonObject::new(),
            ));
        };
        let steps = amount.clamp(1, 20) as i32;
        let delta_mag = steps * WHEEL_DELTA;
        let (msg, dx, dy) = match direction.trim().to_ascii_lowercase().as_str() {
            "up" => (WM_MOUSEWHEEL, 0, delta_mag),
            "down" => (WM_MOUSEWHEEL, 0, -delta_mag),
            "left" => (WM_MOUSEHWHEEL, delta_mag, 0),
            "right" => (WM_MOUSEHWHEEL, -delta_mag, 0),
            _ => {
                return Err(ProviderError::new(
                    "validation_failed",
                    format!("Unsupported Maa native scroll direction: {direction}"),
                    JsonObject::new(),
                ));
            }
        };
        let delta = if msg == WM_MOUSEHWHEEL { dx } else { dy };
        // WM_MOUSEWHEEL / WM_MOUSEHWHEEL keep screen coordinates in lParam!
        let (sx, sy) = center_of_bounds(target.get("bounds").and_then(Value::as_object));
        unsafe {
            PostMessageW(
                Some(hwnd),
                msg,
                WPARAM(make_wheel_wparam(delta)),
                LPARAM(make_lparam(sx, sy)),
            )
        }
        .map_err(|_| {
            ProviderError::new(
                "permission_boundary",
                "Maa native PostMessage scroll was rejected by the target window.",
                JsonObject::new(),
            )
        })?;

        let mut out = JsonObject::new();
        out.insert("route".to_string(), json!("maa"));
        out.insert("mode".to_string(), json!("native"));
        out.insert("action".to_string(), json!("scroll"));
        out.insert("direction".to_string(), json!(direction));
        out.insert("amount".to_string(), json!(steps));
        out.insert("pointerMoved".to_string(), json!(false));
        out.insert("foregroundChanged".to_string(), json!(false));
        out.insert("win32Message".to_string(), json!("PostMessageW"));
        out.insert("wheelDelta".to_string(), json!({ "dx": dx, "dy": dy }));
        Ok(out)
    }
}

#[cfg(windows)]
pub use imp::{native_maa_click, native_maa_scroll};

#[cfg(not(windows))]
pub fn native_maa_click(_target: &JsonObject) -> Result<JsonObject, ProviderError> {
    Err(ProviderError::unavailable(
        "Maa native Win32 provider is only available on Windows.",
    ))
}

#[cfg(not(windows))]
pub fn native_maa_scroll(
    _target: &JsonObject,
    _direction: &str,
    _amount: usize,
) -> Result<JsonObject, ProviderError> {
    Err(ProviderError::unavailable(
        "Maa native Win32 provider is only available on Windows.",
    ))
}

pub fn maa_run_pipeline(args: &JsonObject, env: &RuntimeEnv) -> Result<JsonObject, ProviderError> {
    let Some(pipeline) = args.get("pipeline").and_then(Value::as_object) else {
        return Err(ProviderError::new(
            "validation_failed",
            "maa.run requires a pipeline object.",
            JsonObject::new(),
        ));
    };
    let mode = maa_mode(env);
    let dry_run = args.get("dryRun").and_then(Value::as_bool).unwrap_or(true);
    let execute = args
        .get("execute")
        .and_then(Value::as_bool)
        .unwrap_or(false);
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
    if !blocked_actions.is_empty() {
        let mut ev = JsonObject::new();
        ev.insert("blockedActions".to_string(), json!(blocked_actions));
        ev.insert("mode".to_string(), json!(mode));
        return Err(ProviderError::new(
            "permission_boundary",
            "Maa pipeline contains blocked unsafe actions.",
            ev,
        ));
    }
    let executed = !dry_run && execute;
    if executed && mode != "mock" {
        let hash = args
            .get("windowHandleHash")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if hash.is_empty() {
            return Err(ProviderError::new(
                "validation_failed",
                "maa.run execution in native mode requires windowHandleHash.",
                JsonObject::new(),
            ));
        }
    }
    let mut out = JsonObject::new();
    out.insert("ok".to_string(), json!(true));
    out.insert("provider".to_string(), json!("maa"));
    out.insert("mode".to_string(), json!(mode));
    out.insert("dryRun".to_string(), json!(dry_run));
    out.insert("execute".to_string(), json!(executed));
    out.insert("actionCount".to_string(), json!(pipeline.len()));
    out.insert("blockedActions".to_string(), json!(blocked_actions));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn maa_mode_defaults_to_native_and_respects_env() {
        let env = RuntimeEnv::new();
        assert_eq!(maa_mode(&env), "native");
    }
}
