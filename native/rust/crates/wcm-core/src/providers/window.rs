#[cfg(windows)]
mod imp {
    use std::path::Path;

    use serde_json::{Value, json};
    use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT};
    use windows::Win32::System::SystemInformation::GetTickCount64;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetCursorPos, GetForegroundWindow, GetWindowRect,
        GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, HWND_BOTTOM, IsIconic,
        IsWindowVisible, IsZoomed, SW_RESTORE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOOWNERZORDER, SWP_NOSIZE, SetForegroundWindow, SetWindowPos, ShowWindow,
    };
    use windows::core::{BOOL, PWSTR};

    use crate::providers::{dpi, isolation};
    use crate::providers::{ProviderError, bounds_object, hash_handle};
    use crate::types::JsonObject;

    struct EnumContext<'a> {
        callback: &'a mut dyn FnMut(HWND) -> bool,
    }

    unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ptr = lparam.0 as *mut EnumContext<'_>;
        if ptr.is_null() {
            return BOOL(0);
        }
        let ctx = unsafe { &mut *ptr };
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (ctx.callback)(hwnd))) {
            Ok(true) => BOOL(1),
            Ok(false) | Err(_) => BOOL(0),
        }
    }

    pub fn enum_top_windows<F: FnMut(HWND) -> bool>(mut callback: F) {
        let mut ctx = EnumContext {
            callback: &mut callback,
        };
        let lparam = LPARAM((&raw mut ctx) as isize);
        let _ = unsafe { EnumWindows(Some(enum_windows_proc), lparam) };
    }

    pub fn hwnd_raw(hwnd: HWND) -> isize {
        hwnd.0 as isize
    }

    pub fn hash_handle_from_hwnd(hwnd: HWND) -> String {
        hash_handle(hwnd_raw(hwnd))
    }

    pub fn window_title(hwnd: HWND) -> String {
        let len = unsafe { GetWindowTextLengthW(hwnd) };
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len as usize).saturating_add(1)];
        let copied = unsafe { GetWindowTextW(hwnd, &mut buf) };
        if copied <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..copied as usize])
    }

    pub fn window_class_name(hwnd: HWND) -> String {
        let mut buf = vec![0u16; 256];
        let copied = unsafe { GetClassNameW(hwnd, &mut buf) };
        if copied <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..copied as usize])
    }

    pub fn window_rect(hwnd: HWND) -> Option<RECT> {
        let mut rect = RECT::default();
        unsafe { GetWindowRect(hwnd, &mut rect) }.ok().map(|()| rect)
    }

    pub fn cursor_pos() -> Option<(i32, i32)> {
        let mut pt = POINT::default();
        unsafe { GetCursorPos(&mut pt) }.ok().map(|()| (pt.x, pt.y))
    }

    pub fn foreground_hwnd_raw() -> isize {
        unsafe { GetForegroundWindow() }.0 as isize
    }

    pub fn is_window_minimized(window_handle_hash: &str) -> Option<bool> {
        let hwnd = find_window_by_hash(window_handle_hash)?;
        Some(unsafe { IsIconic(hwnd) }.as_bool())
    }

    pub fn wake_window_by_hash_background(window_handle_hash: &str) -> Option<BackgroundWakeOutcome> {
        let hwnd = find_window_by_hash(window_handle_hash)?;
        Some(wake_minimized_window_background(hwnd))
    }

    pub fn process_name(process_id: u32) -> String {
        if process_id == 0 {
            return String::new();
        }
        struct ProcessHandleGuard(windows::Win32::Foundation::HANDLE);
        impl Drop for ProcessHandleGuard {
            fn drop(&mut self) {
                let _ = unsafe { CloseHandle(self.0) };
            }
        }
        let Ok(handle) =
            (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id) })
        else {
            return String::new();
        };
        let guard = ProcessHandleGuard(handle);
        let mut buf = vec![0u16; 1024];
        let mut size = buf.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(
                guard.0,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut size,
            )
        }
        .is_ok();
        if !ok || size == 0 {
            return String::new();
        }
        let full = String::from_utf16_lossy(&buf[..size as usize]);
        Path::new(&full)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string()
    }

    pub fn window_info(hwnd: HWND) -> Option<JsonObject> {
        let awareness = dpi::ensure_per_monitor_v2_dpi_awareness();
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return None;
        }
        let mut process_id: u32 = 0;
        let _ = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut process_id)) };
        let title = window_title(hwnd);
        let rect = window_rect(hwnd).unwrap_or_default();
        let dwm_rect = dpi::dwm_extended_frame_bounds(hwnd)
            .unwrap_or_else(|| dpi::ScreenRect::new(rect.left, rect.top, rect.right, rect.bottom));
        let client_rect = dpi::client_rect_in_screen(hwnd);
        let dpi_val = dpi::window_dpi(hwnd);
        let minimized = unsafe { IsIconic(hwnd) }.as_bool();
        let maximized = unsafe { IsZoomed(hwnd) }.as_bool();
        let state = if minimized { "minimized" } else { "visible" };

        let mut obj = JsonObject::new();
        let proc_name = process_name(process_id);
        let class_name = window_class_name(hwnd);
        let framework = isolation::classify_ui_framework(&class_name, &proc_name);
        let handle_hash = hash_handle(hwnd_raw(hwnd));
        obj.insert("processId".to_string(), json!(process_id));
        obj.insert("processName".to_string(), json!(proc_name));
        obj.insert("title".to_string(), json!(title));
        obj.insert("className".to_string(), json!(class_name));
        obj.insert("handleHash".to_string(), json!(handle_hash));
        obj.insert("windowHandleHash".to_string(), json!(handle_hash));
        obj.insert("uiFramework".to_string(), json!(framework.as_str()));
        obj.insert(
            "frameworkCapabilities".to_string(),
            Value::Object(isolation::framework_capabilities(framework)),
        );
        if let Some(vd) = isolation::query_window_virtual_desktop(hwnd) {
            obj.insert("virtualDesktop".to_string(), Value::Object(vd.to_json()));
        }
        obj.insert(
            "bounds".to_string(),
            Value::Object(dwm_rect.to_bounds_object()),
        );
        obj.insert(
            "windowRect".to_string(),
            Value::Object(bounds_object(rect.left, rect.top, rect.right, rect.bottom)),
        );
        if let Some(client) = client_rect {
            obj.insert("clientBounds".to_string(), Value::Object(client.to_bounds_object()));
        }
        obj.insert("dpi".to_string(), json!(dpi_val));
        obj.insert("dpiScale".to_string(), json!(dpi::dpi_scale(dpi_val)));
        obj.insert("dpiAwareness".to_string(), json!(awareness));
        obj.insert("windowState".to_string(), json!(state));
        obj.insert("minimized".to_string(), json!(minimized));
        obj.insert("maximized".to_string(), json!(maximized));
        obj.insert("integrityHint".to_string(), json!("unknown"));
        Some(obj)
    }

    /// Result of attempting a non-intrusive background wake on a minimized window.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct BackgroundWakeOutcome {
        pub was_minimized: bool,
        pub still_minimized: bool,
        pub foreground_preserved: bool,
        pub applied: bool,
    }

    /// Wake a minimized window without activating or stealing foreground focus by
    /// showing it with `SW_SHOWNOACTIVATE` and placing it at the bottom of the Z-order.
    pub fn wake_minimized_window_background(hwnd: HWND) -> BackgroundWakeOutcome {
        let before_fg = unsafe { GetForegroundWindow() };
        let was_minimized = unsafe { IsIconic(hwnd) }.as_bool();
        if !was_minimized {
            return BackgroundWakeOutcome {
                was_minimized: false,
                still_minimized: false,
                foreground_preserved: true,
                applied: false,
            };
        }
        let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
        let _ = unsafe {
            SetWindowPos(
                hwnd,
                Some(HWND_BOTTOM),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            )
        };
        let still_minimized = unsafe { IsIconic(hwnd) }.as_bool();
        let after_fg = unsafe { GetForegroundWindow() };
        BackgroundWakeOutcome {
            was_minimized: true,
            still_minimized,
            foreground_preserved: before_fg == after_fg,
            applied: !still_minimized,
        }
    }

    pub fn find_window_by_hash(window_handle_hash: &str) -> Option<HWND> {
        let requested = window_handle_hash.trim().to_ascii_lowercase();
        if requested.is_empty() {
            return None;
        }
        let fg = unsafe { GetForegroundWindow() };
        if !fg.0.is_null() && hash_handle(hwnd_raw(fg)) == requested && window_info(fg).is_some() {
            return Some(fg);
        }
        let mut matched: Option<HWND> = None;
        enum_top_windows(|hwnd| {
            if matched.is_none()
                && hash_handle(hwnd_raw(hwnd)) == requested
                && window_info(hwnd).is_some()
            {
                matched = Some(hwnd);
                return false;
            }
            true
        });
        matched
    }

    fn last_input_age_ms() -> Value {
        let mut info = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        if !unsafe { GetLastInputInfo(&mut info) }.as_bool() {
            return Value::Null;
        }
        let tick = unsafe { GetTickCount64() } as u32;
        let age = tick.wrapping_sub(info.dwTime);
        json!(age)
    }

    fn state_snapshot(rect: RECT, minimized: bool) -> JsonObject {
        let mut obj = JsonObject::new();
        obj.insert(
            "bounds".to_string(),
            Value::Object(bounds_object(rect.left, rect.top, rect.right, rect.bottom)),
        );
        obj.insert(
            "windowState".to_string(),
            json!(if minimized { "minimized" } else { "visible" }),
        );
        obj.insert("minimized".to_string(), json!(minimized));
        obj
    }

    fn action_payload(action: &str, window_handle_hash: &str) -> JsonObject {
        let mut obj = JsonObject::new();
        obj.insert("ok".to_string(), json!(true));
        obj.insert("provider".to_string(), json!("windows-rust"));
        obj.insert("mode".to_string(), json!("rust-win32"));
        obj.insert("action".to_string(), json!(action));
        obj.insert("windowHandleHash".to_string(), json!(window_handle_hash));
        obj.insert("pointerMoved".to_string(), json!(false));
        obj.insert("keyboardInput".to_string(), json!(false));
        obj.insert("foregroundChanged".to_string(), json!(false));
        obj
    }

    pub fn window_list(limit: usize, include_untitled: bool) -> Result<JsonObject, ProviderError> {
        let safe_limit = limit.clamp(1, 200);
        let mut windows: Vec<Value> = Vec::new();
        enum_top_windows(|hwnd| {
            if windows.len() >= safe_limit {
                return false;
            }
            if let Some(info) = window_info(hwnd) {
                let title = info.get("title").and_then(Value::as_str).unwrap_or("");
                if !include_untitled && title.trim().is_empty() {
                    return true;
                }
                windows.push(Value::Object(info));
            }
            true
        });
        let count = windows.len();
        let mut out = JsonObject::new();
        out.insert("ok".to_string(), json!(true));
        out.insert("provider".to_string(), json!("windows-rust"));
        out.insert("mode".to_string(), json!("rust-win32"));
        out.insert("windows".to_string(), Value::Array(windows));
        out.insert("count".to_string(), json!(count));
        Ok(out)
    }

    pub fn window_active() -> Result<JsonObject, ProviderError> {
        let hwnd = unsafe { GetForegroundWindow() };
        let active = if hwnd.0.is_null() {
            Value::Null
        } else {
            window_info(hwnd).map_or(Value::Null, Value::Object)
        };
        let mut out = JsonObject::new();
        out.insert("ok".to_string(), json!(true));
        out.insert("provider".to_string(), json!("windows-rust"));
        out.insert("mode".to_string(), json!("rust-win32"));
        out.insert("active".to_string(), active);
        out.insert("lastInputAgeMs".to_string(), last_input_age_ms());
        out.insert("permissionBoundary".to_string(), json!("unknown"));
        Ok(out)
    }

    pub fn window_focus(window_handle_hash: &str) -> Result<JsonObject, ProviderError> {
        let Some(hwnd) = find_window_by_hash(window_handle_hash) else {
            let mut payload = action_payload("focus", window_handle_hash);
            payload.insert("ok".to_string(), json!(false));
            payload.insert("code".to_string(), json!("target_not_found"));
            payload.insert(
                "message".to_string(),
                json!("windowHandleHash did not match a current top-level window."),
            );
            return Err(ProviderError::new(
                "target_not_found",
                "windowHandleHash did not match a current top-level window.",
                payload,
            ));
        };

        let before_fg = unsafe { GetForegroundWindow() };
        let minimized = unsafe { IsIconic(hwnd) }.as_bool();
        if minimized {
            let rect = window_rect(hwnd).unwrap_or_default();
            let mut payload = action_payload("focus", window_handle_hash);
            payload.insert("ok".to_string(), json!(false));
            payload.insert("code".to_string(), json!("intrusive_fallback_required"));
            payload.insert(
                "message".to_string(),
                json!("window.focus requires window.restore before foreground activation for minimized windows."),
            );
            payload.insert("restoreRecommended".to_string(), json!(true));
            payload.insert("restoreApplied".to_string(), json!(false));
            payload.insert(
                "before".to_string(),
                Value::Object(state_snapshot(rect, true)),
            );
            return Err(ProviderError::new(
                "intrusive_fallback_required",
                "window.focus requires window.restore before foreground activation for minimized windows.",
                payload,
            ));
        }

        let allowed = unsafe { SetForegroundWindow(hwnd) }.as_bool();
        let after_fg = unsafe { GetForegroundWindow() };
        if !allowed && after_fg != hwnd {
            let mut payload = action_payload("focus", window_handle_hash);
            payload.insert("ok".to_string(), json!(false));
            payload.insert("code".to_string(), json!("permission_boundary"));
            payload.insert(
                "message".to_string(),
                json!("Windows rejected foreground activation for the requested window."),
            );
            return Err(ProviderError::new(
                "permission_boundary",
                "Windows rejected foreground activation for the requested window.",
                payload,
            ));
        }

        let mut payload = action_payload("focus", window_handle_hash);
        payload.insert(
            "foregroundChanged".to_string(),
            json!(after_fg == hwnd && before_fg != after_fg),
        );
        payload.insert(
            "alreadyForeground".to_string(),
            json!(before_fg == hwnd && after_fg == hwnd),
        );
        if let Some(info) = window_info(hwnd) {
            payload.insert("window".to_string(), Value::Object(info));
        }
        Ok(payload)
    }

    pub fn window_restore(window_handle_hash: &str) -> Result<JsonObject, ProviderError> {
        let Some(hwnd) = find_window_by_hash(window_handle_hash) else {
            let mut payload = action_payload("restore", window_handle_hash);
            payload.insert("ok".to_string(), json!(false));
            payload.insert("code".to_string(), json!("target_not_found"));
            payload.insert(
                "message".to_string(),
                json!("windowHandleHash did not match a current top-level window."),
            );
            return Err(ProviderError::new(
                "target_not_found",
                "windowHandleHash did not match a current top-level window.",
                payload,
            ));
        };

        let before_fg = unsafe { GetForegroundWindow() };
        let before_rect = window_rect(hwnd);
        let was_minimized = unsafe { IsIconic(hwnd) }.as_bool();
        let restore_recommended = was_minimized;
        if restore_recommended {
            let _ = unsafe { ShowWindow(hwnd, SW_RESTORE) };
        }
        let after_minimized = unsafe { IsIconic(hwnd) }.as_bool();
        let restore_applied = restore_recommended && !after_minimized;
        let after_rect = window_rect(hwnd);
        let after_fg = unsafe { GetForegroundWindow() };
        let bounds_changed = match (before_rect, after_rect) {
            (Some(b), Some(a)) => {
                b.left != a.left || b.top != a.top || b.right != a.right || b.bottom != a.bottom
            }
            _ => false,
        };

        let mut payload = action_payload("restore", window_handle_hash);
        payload.insert("restoreRecommended".to_string(), json!(restore_recommended));
        payload.insert("restoreApplied".to_string(), json!(restore_applied));
        payload.insert(
            "foregroundChanged".to_string(),
            json!(before_fg != after_fg),
        );
        payload.insert("boundsChanged".to_string(), json!(bounds_changed));
        payload.insert(
            "before".to_string(),
            Value::Object(state_snapshot(before_rect.unwrap_or_default(), was_minimized)),
        );
        let after_val = window_info(hwnd)
            .unwrap_or_else(|| state_snapshot(after_rect.unwrap_or_default(), after_minimized));
        payload.insert("after".to_string(), Value::Object(after_val));
        Ok(payload)
    }

    pub fn window_isolation_inspect(
        window_handle_hash: Option<&str>,
    ) -> Result<JsonObject, ProviderError> {
        let hwnd = match window_handle_hash.filter(|s| !s.trim().is_empty()) {
            Some(hash) => {
                let Some(found) = find_window_by_hash(hash) else {
                    let mut payload = JsonObject::new();
                    payload.insert("ok".to_string(), json!(false));
                    payload.insert("code".to_string(), json!("target_not_found"));
                    payload.insert("windowHandleHash".to_string(), json!(hash));
                    payload.insert(
                        "message".to_string(),
                        json!("windowHandleHash did not match a current top-level window."),
                    );
                    return Err(ProviderError::new(
                        "target_not_found",
                        "windowHandleHash did not match a current top-level window.",
                        payload,
                    ));
                };
                found
            }
            None => {
                let fg = unsafe { GetForegroundWindow() };
                if fg.0.is_null() {
                    return Err(ProviderError::unavailable(
                        "No foreground window available to inspect.",
                    ));
                }
                fg
            }
        };

        let Some(info) = window_info(hwnd) else {
            return Err(ProviderError::unavailable(
                "Target window is not visible or could not be inspected.",
            ));
        };
        let mut payload = JsonObject::new();
        payload.insert("ok".to_string(), json!(true));
        payload.insert("window".to_string(), Value::Object(info));
        payload.insert("backgroundSafe".to_string(), json!(true));
        Ok(payload)
    }

    pub fn window_move_to_virtual_desktop(
        window_handle_hash: &str,
        desktop_id: &str,
    ) -> Result<JsonObject, ProviderError> {
        let Some(hwnd) = find_window_by_hash(window_handle_hash) else {
            let mut payload = JsonObject::new();
            payload.insert("ok".to_string(), json!(false));
            payload.insert("code".to_string(), json!("target_not_found"));
            payload.insert("windowHandleHash".to_string(), json!(window_handle_hash));
            payload.insert(
                "message".to_string(),
                json!("windowHandleHash did not match a current top-level window."),
            );
            return Err(ProviderError::new(
                "target_not_found",
                "windowHandleHash did not match a current top-level window.",
                payload,
            ));
        };
        let mut data = isolation::move_window_to_virtual_desktop(hwnd, desktop_id)?;
        data.insert("windowHandleHash".to_string(), json!(window_handle_hash));
        if let Some(vd) = isolation::query_window_virtual_desktop(hwnd) {
            data.insert("virtualDesktop".to_string(), Value::Object(vd.to_json()));
        }
        Ok(data)
    }
}

#[cfg(windows)]
pub use imp::{
    BackgroundWakeOutcome, cursor_pos, find_window_by_hash, foreground_hwnd_raw,
    hash_handle_from_hwnd, hwnd_raw, is_window_minimized, wake_minimized_window_background,
    wake_window_by_hash_background, window_active, window_focus, window_info,
    window_isolation_inspect, window_list, window_move_to_virtual_desktop, window_rect,
    window_restore, window_title,
};

#[cfg(not(windows))]
pub fn window_list(
    _limit: usize,
    _include_untitled: bool,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "Win32 window provider is only available on Windows.",
    ))
}

#[cfg(not(windows))]
pub fn window_active() -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "Win32 window provider is only available on Windows.",
    ))
}

#[cfg(not(windows))]
pub fn window_focus(
    _window_handle_hash: &str,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "Win32 window provider is only available on Windows.",
    ))
}

#[cfg(not(windows))]
pub fn window_restore(
    _window_handle_hash: &str,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "Win32 window provider is only available on Windows.",
    ))
}

#[cfg(not(windows))]
pub fn window_isolation_inspect(
    _window_handle_hash: Option<&str>,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "Window isolation inspection is only available on Windows.",
    ))
}

#[cfg(not(windows))]
pub fn window_move_to_virtual_desktop(
    _window_handle_hash: &str,
    _desktop_id: &str,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "Virtual desktop window migration is only available on Windows.",
    ))
}
