//! Read-only monitor/work-area geometry for the same HWND as the window row.

use serde_json::{Value, json};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;

use crate::providers::dpi;
use crate::types::JsonObject;

fn bounds(rect: RECT) -> Option<Value> {
    let width = i64::from(rect.right) - i64::from(rect.left);
    let height = i64::from(rect.bottom) - i64::from(rect.top);
    (width > 0 && height > 0).then(|| json!({
        "left":rect.left, "top":rect.top, "width":width, "height":height,
    }))
}

fn observation(
    sample: Result<MONITORINFO, &'static str>, dpi_entered: bool, restored: Option<bool>,
) -> JsonObject {
    let mut out = json!({
        "available":false, "bounds":null, "workArea":null, "primary":null,
        "coordinateSpace":"physical_screen",
        "selection":"largest_intersection_or_nearest",
        "dpiContextEstablished":dpi_entered, "dpiContextRestored":restored,
        "reason":null,
    }).as_object().cloned().unwrap();
    let sample = if !dpi_entered { Err("dpi_context_unavailable") }
        else if restored != Some(true) { Err("dpi_context_restore_failed") }
        else { sample };
    match sample {
        Ok(info) => match (bounds(info.rcMonitor), bounds(info.rcWork)) {
            (Some(monitor), Some(work)) => {
                out.insert("available".into(), json!(true));
                out.insert("bounds".into(), monitor);
                out.insert("workArea".into(), work);
                out.insert("primary".into(), json!(info.dwFlags & MONITORINFOF_PRIMARY != 0));
            }
            _ => { out.insert("reason".into(), json!("monitor_geometry_invalid")); }
        },
        Err(reason) => { out.insert("reason".into(), json!(reason)); }
    }
    out
}

pub(super) fn window_monitor(hwnd: HWND) -> JsonObject {
    let scoped = dpi::with_per_monitor_v2_observed(|| {
        let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        if monitor.0.is_null() { return Err("monitor_unavailable"); }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
            return Err("monitor_info_unavailable");
        }
        Ok(info)
    });
    match scoped {
        Some((sample, restored)) => observation(sample, true, Some(restored)),
        None => observation(Err("dpi_context_unavailable"), false, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> MONITORINFO {
        MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            rcMonitor: RECT { left:-1920, top:-100, right:0, bottom:980 },
            rcWork: RECT { left:-1920, top:-60, right:0, bottom:980 },
            dwFlags:MONITORINFOF_PRIMARY }
    }

    #[test]
    fn monitor_observation_preserves_negative_origin_and_distinct_work_area() {
        let out = observation(Ok(sample()), true, Some(true));
        assert_eq!(out["available"], true);
        assert_eq!(out["bounds"], json!({"left":-1920,"top":-100,"width":1920,"height":1080}));
        assert_eq!(out["workArea"], json!({"left":-1920,"top":-60,"width":1920,"height":1040}));
        assert_eq!(out["primary"], true);
        assert_eq!(out["reason"], Value::Null);
        let mut secondary = sample(); secondary.dwFlags = 0;
        assert_eq!(observation(Ok(secondary), true, Some(true))["primary"], false);
        let large = bounds(RECT {left:i32::MIN,top:0,right:i32::MAX,bottom:1}).unwrap();
        assert_eq!(large["width"], 4294967295_i64);
    }

    #[test]
    fn monitor_observation_marks_failed_or_invalid_samples_unavailable() {
        let mut invalid = sample(); invalid.rcWork.right = invalid.rcWork.left;
        let mut inverted = sample(); inverted.rcMonitor.bottom = inverted.rcMonitor.top - 1;
        for (sample, entered, restored, reason) in [
            (Ok(sample()), false, None, "dpi_context_unavailable"),
            (Ok(sample()), true, Some(false), "dpi_context_restore_failed"),
            (Err("monitor_unavailable"), true, Some(true), "monitor_unavailable"),
            (Err("monitor_info_unavailable"), true, Some(true), "monitor_info_unavailable"),
            (Ok(invalid), true, Some(true), "monitor_geometry_invalid"),
            (Ok(inverted), true, Some(true), "monitor_geometry_invalid"),
        ] {
            let out = observation(sample, entered, restored);
            assert_eq!(out["available"], false);
            assert_eq!(out["reason"], reason);
            for field in ["bounds", "workArea", "primary"] { assert_eq!(out[field], Value::Null); }
        }
    }
}
