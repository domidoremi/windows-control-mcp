use serde_json::json;

use crate::types::JsonObject;

#[cfg(windows)]
mod set_bounds;
#[cfg(windows)]
mod monitor;
#[cfg(windows)]
pub use set_bounds::window_set_bounds;

#[cfg(not(windows))]
pub fn window_set_bounds(
    _window_handle_hash: &str, _left: i32, _top: i32, _width: i32, _height: i32,
) -> Result<JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "Win32 window bounds provider is only available on Windows.",
    ))
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum TitleFilter {
    Contains(String),
    Exact(String),
}

#[derive(Default, Debug, PartialEq, Eq)]
pub(crate) struct WindowFilters<'a> {
    pub title: Option<TitleFilter>,
    pub process_id: Option<u32>,
    pub class_name: Option<&'a str>,
    pub process_name: Option<&'a str>,
    pub handle_hash: Option<&'a str>,
}

impl TitleFilter {
    fn contains(text: &str) -> Self {
        Self::Contains(text.to_ascii_lowercase())
    }

    // Callers reject blank and conflicting selectors before enumeration.
    pub(crate) fn from_query(query: &JsonObject) -> Option<Self> {
        if let Some(text) = query.get("titleExact").and_then(|v| v.as_str()) {
            return Some(Self::Exact(text.to_owned()));
        }
        query.get("titleContains").and_then(|v| v.as_str())
            .map(Self::contains)
    }

    pub(crate) fn matches(&self, title: &str) -> bool {
        match self {
            Self::Contains(needle) => title.to_ascii_lowercase().contains(needle),
            Self::Exact(expected) => title == expected,
        }
    }
}

/// Endpoint observations of the user's session. Missing samples are not proof of preservation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SessionSnapshot {
    pub foreground: Option<isize>,
    pub cursor: Option<(i32, i32)>,
}

impl SessionSnapshot {
    pub fn capture() -> Self {
        #[cfg(windows)]
        {
            // Cursor sampling owns its thread DPI scope; observation must not set the host process default.
            let foreground = foreground_hwnd_raw();
            Self {
                foreground: (foreground != 0).then_some(foreground),
                cursor: cursor_pos(),
            }
        }
        #[cfg(not(windows))]
        {
            Self::default()
        }
    }

    pub fn observation_since(self, before: Self) -> SessionObservation {
        SessionObservation {
            foreground_preserved: before.foreground.zip(self.foreground).map(|(a, b)| a == b),
            cursor_preserved: before.cursor.zip(self.cursor).map(|(a, b)| a == b),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SessionObservation {
    pub foreground_preserved: Option<bool>,
    pub cursor_preserved: Option<bool>,
}

impl SessionObservation {
    #[cfg(windows)]
    fn combined(first: Option<bool>, last: Option<bool>) -> Option<bool> {
        match (first, last) {
            (Some(false), _) | (_, Some(false)) => Some(false),
            (Some(true), Some(true)) => Some(true),
            _ => None,
        }
    }

    #[cfg(windows)]
    pub(crate) fn attach_with_prior(self, payload: &mut JsonObject, route_safe: bool) {
        let preserved = |key: &str, outer: Option<bool>| match payload.get(key) {
            None => outer,
            Some(inner) => Self::combined(inner.as_bool(), outer),
        };
        Self {
            foreground_preserved: preserved("foregroundPreserved", self.foreground_preserved),
            cursor_preserved: preserved("cursorPreserved", self.cursor_preserved),
        }.attach(payload, route_safe);
    }

    pub fn attach(self, payload: &mut JsonObject, route_safe: bool) {
        payload.insert("foregroundPreserved".to_string(), json!(self.foreground_preserved));
        payload.insert("cursorPreserved".to_string(), json!(self.cursor_preserved));
        payload.insert(
            "backgroundSafe".to_string(),
            json!(route_safe
                && self.foreground_preserved == Some(true)
                && self.cursor_preserved == Some(true)),
        );
        let reason = if self.foreground_preserved == Some(false) || self.cursor_preserved == Some(false) {
            Some("user_session_changed_during_operation")
        } else if self.foreground_preserved.is_none() || self.cursor_preserved.is_none() {
            Some("user_session_observation_unavailable")
        } else {
            None
        };
        if let Some(reason) = reason {
            // Endpoint changes do not establish whether the provider or the user caused them.
            payload.insert("sessionObservationReason".to_string(), json!(reason));
            payload.entry("degradedReason".to_string()).or_insert_with(|| json!(reason));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeIdentityPhase {
    BeforeWake,
    BeforeLowering,
    Readback,
    AfterSettle,
}

/// Observed result of a background wake, including failure after the restore has already occurred.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundWakeOutcome {
    pub identity_phase: WakeIdentityPhase,
    pub identity_matched: Option<bool>,
    pub was_minimized: bool,
    pub still_minimized: bool,
    pub foreground_preserved: Option<bool>,
    pub cursor_preserved: Option<bool>,
    pub applied: bool,
    /// Acknowledgment of the lowering API, not a readback of the resulting Z-order.
    pub z_order_lowered: bool,
    /// Absolute non-topmost, top-level bottom placement. Missing samples are unknown.
    pub z_order_at_bottom: Option<bool>,
    /// The target is directly above the actual Shell bottom in both neighbor readbacks.
    pub z_order_above_shell: Option<bool>,
    /// Readback after settling, in the same order as the two initial samples.
    pub settled_z_order: (Option<bool>, Option<bool>),
    pub error: Option<String>,
}

fn confirmed_boundary(samples: (Option<bool>, Option<bool>)) -> Option<&'static str> {
    match samples {
        (Some(true), _) => Some("absolute_bottom"),
        (Some(false), Some(true)) => Some("immediate_shell_predecessor"),
        _ => None,
    }
}

impl BackgroundWakeOutcome {
    pub(crate) fn trusted_final_sample(&self, sample: Option<bool>) -> Option<bool> {
        sample.filter(|_| self.identity_matched == Some(true))
    }

    pub(crate) fn attach(&self, payload: &mut JsonObject) {
        let phase = match self.identity_phase {
            WakeIdentityPhase::BeforeWake => "before_wake",
            WakeIdentityPhase::BeforeLowering => "before_lowering",
            WakeIdentityPhase::Readback => "readback",
            WakeIdentityPhase::AfterSettle => "after_settle",
        };
        payload.insert("wakeTargetIdentityScope".to_string(), json!("thread_process"));
        payload.insert("wakeTargetIdentityPhase".to_string(), json!(phase));
        payload.insert("wakeTargetIdentityMatched".to_string(), json!(self.identity_matched));
        // Losing identity during restore invalidates IsIconic. A later loss preserves prior readback.
        let applied = (!self.was_minimized || self.identity_matched == Some(true)
            || self.identity_phase == WakeIdentityPhase::AfterSettle).then_some(self.applied);
        payload.insert("minimizedWakeAttempted".to_string(), json!(self.was_minimized));
        payload.insert("minimizedWakeApplied".to_string(), json!(applied));
        payload.insert("wokeFromMinimized".to_string(), json!(applied));
        payload.insert("windowStateChanged".to_string(), json!(applied));
        payload.insert("zOrderLowered".to_string(), json!(self.z_order_lowered));
        payload.insert("wakeZOrderAtBottom".to_string(), json!(self.z_order_at_bottom));
        payload.insert("wakeZOrderAboveShell".to_string(), json!(self.z_order_above_shell));
        payload.insert(
            "wakeZOrderBoundary".to_string(),
            json!(confirmed_boundary((self.z_order_at_bottom, self.z_order_above_shell)).unwrap_or("unconfirmed")),
        );
        if self.identity_phase == WakeIdentityPhase::AfterSettle {
            payload.insert("wakeSettledMinimized".into(), json!(self.trusted_final_sample(Some(self.still_minimized))));
            payload.insert("wakeSettledZOrder".into(), json!({
                "atBottom": self.settled_z_order.0,
                "aboveShell": self.settled_z_order.1,
                "boundary": confirmed_boundary(self.settled_z_order).unwrap_or("unconfirmed"),
            }));
        }
        payload.insert(
            "wakeZOrderObservationScope".to_string(),
            json!("non_topmost_top_level_absolute_or_immediate_shell_neighbor_snapshot"),
        );
        payload.insert("wakeForegroundPreserved".to_string(), json!(self.foreground_preserved));
        payload.insert("wakeCursorPreserved".to_string(), json!(self.cursor_preserved));
        if let Some(error) = &self.error {
            payload.insert("wakeError".to_string(), json!(error));
        }
    }

    pub(crate) fn safe_to_continue(&self) -> bool {
        self.restored_at_background_boundary()
            && self.foreground_preserved == Some(true)
            && self.cursor_preserved == Some(true)
    }

    pub(crate) fn restored_at_background_boundary(&self) -> bool {
        self.identity_matched == Some(true) && !self.still_minimized
            && (!self.was_minimized
                || (self.z_order_lowered
                    && confirmed_boundary((self.z_order_at_bottom, self.z_order_above_shell)).is_some()
                    && (self.identity_phase != WakeIdentityPhase::AfterSettle
                        || confirmed_boundary(self.settled_z_order).is_some())))
    }
}

#[cfg(windows)]
mod imp {
    use std::path::Path;

    use serde_json::{Value, json};
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_SUCCESS, GetLastError, HWND, LPARAM, POINT, RECT, SetLastError,
    };
    use windows::Win32::System::SystemInformation::GetTickCount64;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetPhysicalCursorPos, GetForegroundWindow, GetWindow,
        GetShellWindow, GetWindowInfo, GetWindowTextW, GetWindowThreadProcessId,
        GW_HWNDLAST, GW_HWNDNEXT, GW_HWNDPREV, HWND_BOTTOM, IsIconic,
        IsWindowVisible, IsZoomed, SW_RESTORE, SW_SHOWNORMAL, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOOWNERZORDER, SWP_NOSIZE, SetForegroundWindow, SetWindowPos, ShowWindow, WINDOWINFO,
        WS_CHILD, WS_EX_TOPMOST,
    };
    use windows::core::{BOOL, PWSTR};

    use crate::providers::{action_evidence, dpi, isolation};
    use crate::providers::{ProviderError, bounds_object, hash_handle};
    use crate::types::JsonObject;
    use super::{BackgroundWakeOutcome, SessionObservation, SessionSnapshot, TitleFilter, WakeIdentityPhase, WindowFilters};

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(crate) struct TargetIdentity {
        pub(crate) thread: u32,
        pub(crate) process: u32,
    }

    impl TargetIdentity {
        pub(crate) fn capture(target: HWND) -> Option<Self> {
            let mut process = 0;
            let thread = unsafe { GetWindowThreadProcessId(target, Some(&mut process)) };
            (thread != 0 && process != 0).then_some(Self { thread, process })
        }
    }

    struct EnumContext<'a> {
        callback: &'a mut dyn FnMut(HWND) -> bool,
        stopped: bool,
        callback_failed: bool,
    }

    unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ptr = lparam.0 as *mut EnumContext<'_>;
        if ptr.is_null() {
            return BOOL(0);
        }
        let ctx = unsafe { &mut *ptr };
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (ctx.callback)(hwnd))) {
            Ok(true) => BOOL(1),
            Ok(false) => {
                ctx.stopped = true;
                BOOL(0)
            }
            Err(_) => {
                ctx.callback_failed = true;
                BOOL(0)
            }
        }
    }

    pub fn enum_top_windows<F: FnMut(HWND) -> bool>(mut callback: F) -> Result<(), ProviderError> {
        let mut ctx = EnumContext {
            callback: &mut callback,
            stopped: false,
            callback_failed: false,
        };
        let lparam = LPARAM((&raw mut ctx) as isize);
        let result = unsafe { EnumWindows(Some(enum_windows_proc), lparam) };
        if ctx.callback_failed {
            Err(ProviderError::unavailable("Window enumeration callback failed."))
        } else if ctx.stopped {
            Ok(())
        } else {
            result.map_err(|err| ProviderError::unavailable(format!("EnumWindows failed: {err}")))
        }
    }

    pub fn hwnd_raw(hwnd: HWND) -> isize {
        hwnd.0 as isize
    }

    pub fn hash_handle_from_hwnd(hwnd: HWND) -> String {
        hash_handle(hwnd_raw(hwnd))
    }

    fn read_title(mut read: impl FnMut(&mut [u16]) -> Option<usize>) -> Option<String> {
        // The title may grow between Win32 calls. A full buffer can be a prefix.
        let mut short = [0u16; 512];
        let copied = read(&mut short)?;
        if copied < short.len() - 1 {
            return Some(String::from_utf16_lossy(&short[..copied]));
        }
        let mut long = vec![0u16; 65_535 + 2];
        let copied = read(&mut long)?;
        (copied < long.len() - 1).then(|| String::from_utf16_lossy(&long[..copied]))
    }

    fn observed_window_title(hwnd: HWND) -> Option<String> {
        read_title(|buffer| {
            unsafe { SetLastError(ERROR_SUCCESS) };
            let copied = unsafe { GetWindowTextW(hwnd, buffer) };
            (copied > 0 || (copied == 0 && unsafe { GetLastError() } == ERROR_SUCCESS))
                .then_some(copied as usize)
        })
    }

    pub fn window_title(hwnd: HWND) -> String {
        observed_window_title(hwnd).unwrap_or_default()
    }

    pub fn window_class_name(hwnd: HWND) -> String {
        // Leave space for the terminator and a detectable truncation boundary.
        let mut buf = [0u16; 258];
        let copied = unsafe { GetClassNameW(hwnd, &mut buf) };
        if copied <= 0 || copied as usize >= buf.len() - 1 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..copied as usize])
    }

    pub fn window_rect(hwnd: HWND) -> Option<RECT> {
        dpi::window_rect_in_screen(hwnd).map(|rect| RECT {
            left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom,
        })
    }

    pub fn cursor_pos() -> Option<(i32, i32)> {
        dpi::with_per_monitor_v2(|| {
            let mut pt = POINT::default();
            unsafe { GetPhysicalCursorPos(&mut pt) }.ok().map(|()| (pt.x, pt.y))
        }).flatten()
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
        Some(wake_shared_window_background(hwnd, None))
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
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return None;
        }
        Some(describe_window(hwnd, observed_window_title(hwnd), window_process_id(hwnd), window_class_name(hwnd), None))
    }

    fn window_process_id(hwnd: HWND) -> u32 {
        let mut process_id: u32 = 0;
        let thread_id = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut process_id)) };
        if thread_id == 0 { 0 } else { process_id }
    }

    fn describe_window(
        hwnd: HWND, title: Option<String>, process_id: u32, class_name: String, sampled_name: Option<String>,
    ) -> JsonObject {
        let rect = window_rect(hwnd);
        let dwm_rect = dpi::dwm_extended_frame_bounds(hwnd)
            .or_else(|| rect.map(|rect| {
                dpi::ScreenRect::new(rect.left, rect.top, rect.right, rect.bottom)
            }));
        let client_rect = dpi::client_rect_in_screen(hwnd);
        let dpi_val = dpi::window_dpi(hwnd);
        let minimized = unsafe { IsIconic(hwnd) }.as_bool();
        let maximized = unsafe { IsZoomed(hwnd) }.as_bool();
        let state = if minimized { "minimized" } else { "visible" };

        let mut obj = JsonObject::new();
        let proc_name = sampled_name.unwrap_or_else(|| process_name(process_id));
        let framework = isolation::classify_ui_framework(&class_name, &proc_name);
        let handle_hash = hash_handle(hwnd_raw(hwnd));
        obj.insert("processId".to_string(), json!(process_id));
        obj.insert("processName".to_string(), json!(proc_name));
        obj.insert("titleReadComplete".to_string(), json!(title.is_some()));
        obj.insert("title".to_string(), json!(title.unwrap_or_default()));
        obj.insert("className".to_string(), json!(class_name));
        obj.insert("handleHash".to_string(), json!(handle_hash));
        obj.insert("windowHandleHash".to_string(), json!(handle_hash));
        obj.insert("uiFramework".to_string(), json!(framework.as_str()));
        obj.insert(
            "frameworkCapabilities".to_string(),
            Value::Object(isolation::framework_capabilities(framework)),
        );
        let vd = isolation::query_window_virtual_desktop(hwnd);
        obj.insert("virtualDesktop".to_string(), Value::Object(vd.to_json()));
        if let Some(bounds) = dwm_rect {
            obj.insert("bounds".to_string(), Value::Object(bounds.to_bounds_object()));
        }
        if let Some(rect) = rect {
            obj.insert(
                "windowRect".to_string(),
                Value::Object(bounds_object(rect.left, rect.top, rect.right, rect.bottom)),
            );
        }
        if let Some(client) = client_rect {
            obj.insert("clientBounds".to_string(), Value::Object(client.to_bounds_object()));
        }
        obj.insert("dpi".to_string(), json!(dpi_val));
        obj.insert("dpiScale".to_string(), json!(dpi::dpi_scale(dpi_val)));
        obj.insert("dpiAwareness".to_string(), json!("per_monitor_v2_scoped"));
        obj.insert("geometryCoordinateSpace".to_string(), json!("physical_screen"));
        obj.insert("monitor".to_string(), Value::Object(super::monitor::window_monitor(hwnd)));
        let missing_geometry: Vec<&str> = [
            (rect.is_none(), "window_rect_unavailable"),
            (dwm_rect.is_none(), "capture_bounds_unavailable"),
            (client_rect.is_none(), "client_bounds_unavailable"),
        ].into_iter().filter_map(|(missing, reason)| missing.then_some(reason)).collect();
        obj.insert("geometryComplete".to_string(), json!(missing_geometry.is_empty()));
        if !missing_geometry.is_empty() {
            obj.insert("geometryErrors".to_string(), json!(missing_geometry));
        }
        obj.insert("windowState".to_string(), json!(state));
        obj.insert("minimized".to_string(), json!(minimized));
        obj.insert("maximized".to_string(), json!(maximized));
        obj.insert("integrityHint".to_string(), json!("unknown"));
        obj
    }

    fn non_topmost_bottom_snapshot(hwnd: HWND) -> (Option<bool>, Option<bool>) {
        let mut info = WINDOWINFO {
            cbSize: std::mem::size_of::<WINDOWINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetWindowInfo(hwnd, &mut info) }.is_err() {
            return (None, None);
        }
        if info.dwStyle.0 & WS_CHILD.0 != 0 || info.dwExStyle.0 & WS_EX_TOPMOST.0 != 0 {
            return (Some(false), Some(false));
        }
        let Ok(last) = (unsafe { GetWindow(hwnd, GW_HWNDLAST) }) else {
            return (None, None);
        };
        if last == hwnd {
            return (Some(true), None);
        }
        // The Shell can remain below HWND_BOTTOM requests on the input desktop.
        // Preserve the absolute miss and accept only this exact handle topology.
        let shell = unsafe { GetShellWindow() };
        if shell.is_invalid() || last != shell {
            return (Some(false), Some(false));
        }
        let next = unsafe { GetWindow(hwnd, GW_HWNDNEXT) }.ok();
        let previous = unsafe { GetWindow(shell, GW_HWNDPREV) }.ok();
        let above_shell = next.zip(previous)
            .map(|(next, previous)| next == shell && previous == hwnd);
        (Some(false), above_shell)
    }

    /// Request a non-activated restore and bottom placement, then read back its endpoints.
    /// Readback accepts the absolute bottom or its immediate actual-Shell predecessor.
    /// The non-topmost top-level snapshots do not establish continuous safety.
    pub fn wake_minimized_window_background(hwnd: HWND) -> BackgroundWakeOutcome {
        wake_window(hwnd, false, None).1
    }

    pub(crate) fn wake_owned_target((hwnd, owner): VisualTarget) -> BackgroundWakeOutcome {
        wake_window(hwnd, false, Some(owner)).1
    }

    pub(crate) fn wake_shared_window_background(hwnd: HWND, bound: Option<TargetIdentity>) -> BackgroundWakeOutcome {
        wake_window(hwnd, true, bound).1
    }

    pub(crate) fn wake_interaction_target(hash: &str) -> Option<(Option<VisualTarget>, BackgroundWakeOutcome)> {
        Some(wake_window(find_window_by_hash(hash)?, true, None))
    }

    fn wake_window(
        hwnd: HWND, shared: bool, bound: Option<TargetIdentity>,
    ) -> (Option<VisualTarget>, BackgroundWakeOutcome) {
        let before = SessionSnapshot::capture();
        let identity = || TargetIdentity::capture(hwnd);
        let minimized = || unsafe { IsIconic(hwnd) }.as_bool();
        // Never adopt a replacement owner when the caller already identified this window.
        let expected = bound.or_else(identity);
        let mut result = restore_checked(
            expected, identity, minimized,
            || { let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) }; },
            || unsafe {
                SetWindowPos(hwnd, Some(HWND_BOTTOM), 0, 0, 0, 0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER)
            }.map_err(|err| format!("SetWindowPos(HWND_BOTTOM) failed: {err}")),
            || non_topmost_bottom_snapshot(hwnd),
        );
        let observation = SessionSnapshot::capture().observation_since(before);
        result.foreground_preserved = observation.foreground_preserved;
        result.cursor_preserved = observation.cursor_preserved;
        // Owned desktops have a separate lease-bounded wait and job identity check.
        if shared && result.applied && result.safe_to_continue() && let Some(expected) = expected {
            std::thread::sleep(std::time::Duration::from_millis(50));
            recheck_wake_target(&mut result, (hwnd, expected), before);
        }
        (expected.map(|owner| (hwnd, owner)), result)
    }

    fn restore_checked(
        expected: Option<TargetIdentity>, mut identity: impl FnMut() -> Option<TargetIdentity>,
        mut minimized: impl FnMut() -> bool, restore: impl FnOnce(),
        lower: impl FnOnce() -> Result<(), String>, boundary: impl FnOnce() -> (Option<bool>, Option<bool>),
    ) -> BackgroundWakeOutcome {
        let mut result = BackgroundWakeOutcome {
            identity_phase: WakeIdentityPhase::BeforeWake, identity_matched: None,
            was_minimized: false, still_minimized: false, applied: false,
            foreground_preserved: None, cursor_preserved: None,
            z_order_lowered: false, z_order_at_bottom: None, z_order_above_shell: None,
            settled_z_order: (None, None), error: None,
        };
        let Some(expected) = expected else {
            result.error = Some("Window identity unavailable before background wake.".into());
            return result;
        };
        if minimized() {
            // IsIconic may have sampled a replacement window. Check ownership before mutation.
            result.identity_matched = identity().map(|current| current == expected);
            if result.identity_matched != Some(true) {
                result.error = Some("Window identity unconfirmed before restore. Wake skipped.".into());
                return result;
            }
            result.was_minimized = true;
            restore();
            result.identity_phase = WakeIdentityPhase::BeforeLowering;
            result.identity_matched = identity().map(|current| current == expected);
            if result.identity_matched != Some(true) {
                result.error = Some("Window identity unconfirmed after restore. Lowering skipped.".into());
                return result;
            }
            result.error = lower().err();
            result.z_order_lowered = result.error.is_none();
            result.still_minimized = minimized();
            (result.z_order_at_bottom, result.z_order_above_shell) = boundary();
        }
        result.identity_phase = WakeIdentityPhase::Readback;
        result.identity_matched = identity().map(|current| current == expected);
        if result.identity_matched != Some(true) {
            result.z_order_at_bottom = None;
            result.z_order_above_shell = None;
            result.error.get_or_insert_with(|| "Window identity unconfirmed during wake readback.".into());
        } else if result.was_minimized {
            result.applied = !result.still_minimized;
            result.error = result.error.or_else(|| match (result.z_order_at_bottom, result.z_order_above_shell) {
                (Some(true), _) | (Some(false), Some(true)) => None,
                (Some(false), Some(false)) => Some(
                    "Window was not observed at the absolute Z-order bottom or directly above the Shell bottom."
                        .to_string(),
                ),
                _ => Some("Background wake Z-order readback was unavailable.".to_string()),
            });
            if result.still_minimized {
                result.error.get_or_insert_with(|| {
                    "Window was still minimized at initial background wake readback.".into()
                });
            }
        }
        result
    }

    pub(crate) fn recheck_wake_target(
        result: &mut BackgroundWakeOutcome, (hwnd, owner): VisualTarget, before: SessionSnapshot,
    ) {
        let minimized = unsafe { IsIconic(hwnd) }.as_bool();
        let boundary = non_topmost_bottom_snapshot(hwnd);
        check_settled_target(
            result, owner, TargetIdentity::capture(hwnd), minimized, boundary,
            SessionSnapshot::capture().observation_since(before),
        );
    }

    fn check_settled_target(
        result: &mut BackgroundWakeOutcome, expected: TargetIdentity,
        observed: Option<TargetIdentity>, minimized: bool, boundary: (Option<bool>, Option<bool>),
        session: SessionObservation,
    ) {
        // A later matching endpoint cannot fill a gap in the initial owned-desktop sample.
        result.foreground_preserved = SessionObservation::combined(result.foreground_preserved, session.foreground_preserved);
        result.cursor_preserved = SessionObservation::combined(result.cursor_preserved, session.cursor_preserved);
        result.identity_phase = WakeIdentityPhase::AfterSettle;
        result.identity_matched = observed.map(|current| current == expected);
        if result.identity_matched != Some(true) {
            result.error = Some("Window identity unconfirmed after background wake settling.".into());
            return;
        }
        result.settled_z_order = boundary;
        result.still_minimized = minimized;
        if minimized {
            result.error = Some("Window was minimized again after background wake.".into());
        } else if !result.restored_at_background_boundary() {
            result.error = Some("Z-order bottom placement unconfirmed after background wake settling.".into());
        } else if !result.safe_to_continue() {
            result.error = Some("Foreground or cursor preservation unconfirmed after background wake settling.".into());
        }
    }

    fn matches_visible_window_hash(
        hwnd: HWND, requested: &str, is_visible: impl FnOnce(HWND) -> bool,
    ) -> bool {
        hash_handle(hwnd_raw(hwnd)) == requested && is_visible(hwnd)
    }

    pub(crate) type VisualTarget = (HWND, TargetIdentity);

    // Store only a comparison key across calls. Always dispatch through the freshly resolved HWND.
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(crate) struct FrameIdentity(isize, TargetIdentity);

    impl From<VisualTarget> for FrameIdentity {
        fn from((hwnd, owner): VisualTarget) -> Self {
            Self(hwnd_raw(hwnd), owner)
        }
    }

    impl std::fmt::Debug for FrameIdentity {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("FrameIdentity")
        }
    }

    pub(crate) fn visual_target_by_hash(hash: &str) -> Option<VisualTarget> {
        let hwnd = find_window_by_hash(hash)?;
        Some((hwnd, TargetIdentity::capture(hwnd)?))
    }

    pub fn find_window_by_hash(window_handle_hash: &str) -> Option<HWND> {
        let requested = window_handle_hash.trim().to_ascii_lowercase();
        if requested.is_empty() {
            return None;
        }
        let fg = unsafe { GetForegroundWindow() };
        if !fg.0.is_null() && matches_visible_window_hash(
            fg, &requested, |hwnd| unsafe { IsWindowVisible(hwnd) }.as_bool(),
        ) {
            return Some(fg);
        }
        let mut matched: Option<HWND> = None;
        enum_top_windows(|hwnd| {
            if matched.is_none()
                && matches_visible_window_hash(
                    hwnd, &requested, |hwnd| unsafe { IsWindowVisible(hwnd) }.as_bool(),
                )
            {
                matched = Some(hwnd);
                return false;
            }
            true
        }).ok()?;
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

    fn state_snapshot(rect: Option<RECT>, minimized: bool) -> JsonObject {
        let mut obj = JsonObject::new();
        if let Some(rect) = rect {
            obj.insert(
                "bounds".to_string(),
                Value::Object(bounds_object(rect.left, rect.top, rect.right, rect.bottom)),
            );
        } else {
            obj.insert("geometryErrors".to_string(), json!(["window_rect_unavailable"]));
        }
        obj.insert("geometryComplete".to_string(), json!(rect.is_some()));
        obj.insert("geometryCoordinateSpace".to_string(), json!("physical_screen"));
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
        window_list_filtered(limit, 0, include_untitled, WindowFilters::default())
    }

    pub(crate) fn window_list_filtered(
        limit: usize, offset: usize, include_untitled: bool, filters: WindowFilters<'_>,
    ) -> Result<JsonObject, ProviderError> {
        let page = WindowListPage::new(limit, include_untitled, filters.title, filters.process_id, filters.class_name)
            .with_offset(offset)
            .with_process_name_filter(filters.process_name);
        window_list_selected(page, filters.handle_hash)
    }

    pub fn window_list_by_hash(window_handle_hash: &str) -> Result<JsonObject, ProviderError> {
        window_list_selected(WindowListPage::new(200, true, None, None, None), Some(window_handle_hash))
    }

    pub(crate) fn window_wait_candidates(
        title_filter: Option<TitleFilter>, process_id: Option<u32>, class_name: Option<&str>,
        process_name_filter: Option<&str>,
    ) -> Result<JsonObject, ProviderError> {
        let page = WindowListPage::for_wait(title_filter, process_id, class_name)
            .with_process_name_filter(process_name_filter);
        window_list_selected(page, None)
    }

    struct WindowListPage {
        limit: usize,
        matches_to_skip: usize,
        include_untitled: bool,
        title_filter: Option<TitleFilter>,
        process_id: Option<u32>,
        class_name: Option<String>,
        process_name_filter: Option<String>,
        wait_candidates: bool,
        windows: Vec<Value>,
        truncated: bool,
        title_filter_complete: bool,
        process_id_filter_complete: bool,
        class_name_filter_complete: bool,
        process_name_filter_complete: bool,
    }

    impl WindowListPage {
        fn for_wait(title_filter: Option<TitleFilter>, process_id: Option<u32>, class_name: Option<&str>) -> Self {
            Self { wait_candidates: true, ..Self::new(200, true, title_filter, process_id, class_name) }
        }

        fn new(
            limit: usize, include_untitled: bool, title_filter: Option<TitleFilter>, process_id: Option<u32>,
            class_name: Option<&str>,
        ) -> Self {
            Self {
                limit: limit.clamp(1, 200),
                matches_to_skip: 0,
                include_untitled,
                title_filter,
                process_id,
                class_name: class_name.map(str::to_owned),
                process_name_filter: None,
                wait_candidates: false,
                windows: Vec::new(),
                truncated: false,
                title_filter_complete: true,
                process_id_filter_complete: true,
                class_name_filter_complete: true,
                process_name_filter_complete: true,
            }
        }

        fn with_offset(mut self, offset: usize) -> Self {
            self.matches_to_skip = offset;
            self
        }

        fn with_process_name_filter(mut self, filter: Option<&str>) -> Self {
            self.process_name_filter = filter.map(str::to_owned);
            self
        }

        fn observation_completed(&self) -> bool {
            !self.truncated && self.title_filter_complete && self.process_id_filter_complete
                && self.class_name_filter_complete && self.process_name_filter_complete
        }

        fn visit_window(
            &mut self, read_pid: impl Fn() -> u32, read_title: impl FnOnce() -> Option<String>,
            read_class: impl Fn() -> String, read_process_name: impl FnOnce(u32) -> String,
            describe: impl FnOnce(Option<String>, u32, String, Option<String>) -> JsonObject,
        ) -> bool {
            let mut sampled_pid = if let Some(expected) = self.process_id {
                let pid = read_pid();
                if pid != 0 && pid != expected {
                    return true;
                }
                Some(pid)
            } else {
                None
            };
            let title = read_title();
            let title_matches = match (&self.title_filter, title.as_deref()) {
                (None, _) if self.include_untitled => Some(true),
                (_, None) => None,
                (None, Some(text)) => Some(!text.trim().is_empty()),
                (Some(filter), Some(text)) => Some(filter.matches(text)),
            };
            if title_matches == Some(false) {
                return true;
            }
            let sampled_class = if let Some(expected) = &self.class_name {
                let name = read_class();
                if !name.is_empty() && &name != expected {
                    return true;
                }
                Some(name)
            } else {
                None
            };
            // Open the process only after the cheaper selectors have passed. Some("")
            // is an unreadable sample, distinct from a name not yet requested.
            let sampled_name = if let Some(expected) = &self.process_name_filter {
                let pid = *sampled_pid.get_or_insert_with(&read_pid);
                let name = read_process_name(pid);
                if !name.is_empty() && !name.eq_ignore_ascii_case(expected) {
                    return true;
                }
                Some(name)
            } else {
                None
            };
            // A known mismatch rules the window out even if another selector was
            // unreadable. Waits retain uncertain candidates for the remaining selectors.
            if !self.wait_candidates {
                let pid_unknown = self.process_id.is_some() && sampled_pid == Some(0);
                let class_unknown = sampled_class.as_deref() == Some("");
                let name_unknown = sampled_name.as_deref() == Some("");
                if pid_unknown || class_unknown || name_unknown || title_matches.is_none() {
                    self.process_id_filter_complete &= !pid_unknown;
                    self.title_filter_complete &= title_matches.is_some();
                    self.class_name_filter_complete &= !class_unknown;
                    self.process_name_filter_complete &= !name_unknown;
                    return true;
                }
                if self.matches_to_skip > 0 {
                    self.matches_to_skip -= 1;
                    return true;
                }
            }
            // EnumWindows continues until one extra match proves the page is truncated.
            if self.windows.len() >= self.limit {
                self.truncated = true;
                return false;
            }
            self.windows.push(Value::Object(describe(
                title, sampled_pid.unwrap_or_else(read_pid), sampled_class.unwrap_or_else(read_class), sampled_name,
            )));
            true
        }
    }

    fn window_list_selected(
        mut page: WindowListPage, window_handle_hash: Option<&str>,
    ) -> Result<JsonObject, ProviderError> {
        let selected_hash = window_handle_hash.map(|hash| hash.trim().to_ascii_lowercase());
        let route = if selected_hash.is_some() { "win32-window-query" } else { "win32-window-list" };
        let enumeration_scope = match (page.process_id, &page.class_name, &page.title_filter) {
            (Some(_), _, _) if page.wait_candidates => "visible_process_candidates",
            (Some(_), _, _) => "visible_process_matches",
            _ if page.process_name_filter.is_some() && page.wait_candidates => "visible_process_name_candidates",
            _ if page.process_name_filter.is_some() => "visible_process_name_matches",
            (_, Some(_), _) if page.wait_candidates => "visible_class_candidates",
            (_, Some(_), _) => "visible_class_matches",
            (_, _, Some(_)) if page.wait_candidates => "visible_title_candidates",
            (_, _, Some(_)) => "visible_title_matches",
            _ if page.include_untitled => "visible_top_level",
            _ => "visible_titled_top_level",
        };
        enum_top_windows(|hwnd| {
            if selected_hash.as_ref().is_some_and(|hash| hash_handle(hwnd_raw(hwnd)) != *hash)
                || !unsafe { IsWindowVisible(hwnd) }.as_bool()
            {
                return true;
            }
            page.visit_window(
                || window_process_id(hwnd), || observed_window_title(hwnd),
                || window_class_name(hwnd), process_name,
                |title, pid, class, name| describe_window(hwnd, title, pid, class, name),
            )
        }).map_err(|mut error| {
            error.payload.insert("route".to_string(), json!(route));
            error.payload.insert("observationCompleted".to_string(), json!(false));
            error.payload.insert("observationStatus".to_string(), json!("unavailable"));
            error.payload.insert("enumerationScope".to_string(), json!(enumeration_scope));
            if !page.wait_candidates && page.process_name_filter.is_some() {
                error.payload.insert("processNameFilterComplete".into(), json!(false));
            }
            if !page.wait_candidates && page.class_name.is_some() {
                error.payload.insert("classNameFilterComplete".into(), json!(false));
            }
            if !page.wait_candidates && let Some(pid) = page.process_id {
                error.payload.insert("requestedProcessId".into(), json!(pid));
                error.payload.insert("processIdFilterComplete".into(), json!(false));
            }
            if let Some(hash) = &selected_hash {
                error.payload.insert("windowHandleHash".to_string(), json!(hash));
            }
            error
        })?;
        let completed = page.observation_completed();
        let WindowListPage { windows, truncated, title_filter_complete, process_id_filter_complete, .. } = page;
        let count = windows.len();
        let mut out = JsonObject::new();
        out.insert("ok".to_string(), json!(true));
        out.insert("provider".to_string(), json!("windows-rust"));
        out.insert("mode".to_string(), json!("rust-win32"));
        out.insert("route".to_string(), json!(route));
        out.insert("windows".to_string(), Value::Array(windows));
        out.insert("count".to_string(), json!(count));
        out.insert("truncated".to_string(), json!(truncated));
        out.insert("titleFilterComplete".to_string(), json!(title_filter_complete));
        if !page.wait_candidates && page.process_name_filter.is_some() {
            out.insert("processNameFilterComplete".into(), json!(page.process_name_filter_complete));
        }
        if !page.wait_candidates && page.class_name.is_some() {
            out.insert("classNameFilterComplete".into(), json!(page.class_name_filter_complete));
        }
        if !page.wait_candidates && let Some(pid) = page.process_id {
            out.insert("requestedProcessId".into(), json!(pid));
            out.insert("processIdFilterComplete".into(), json!(process_id_filter_complete));
        }
        out.insert("observationCompleted".into(), json!(completed));
        out.insert("enumerationScope".to_string(), json!(enumeration_scope));
        if let Some(hash) = selected_hash {
            out.insert("windowHandleHash".to_string(), json!(hash));
        }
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

    fn complete_window_action(
        mut payload: JsonObject, dispatched: bool, observed: bool, same_owner: bool,
    ) -> Result<JsonObject, ProviderError> {
        let verified = observed && same_owner;
        payload.insert("dispatched".into(), json!(dispatched));
        payload.insert("verified".into(), json!(verified));
        payload.insert("windowIdentityMatched".into(), json!(same_owner));
        if verified {
            return Ok(payload);
        }
        let message = "Window readback did not confirm the requested state on the original target.";
        payload.insert("ok".into(), json!(false));
        payload.insert("code".into(), json!("verification_failed"));
        payload.insert("message".into(), json!(message));
        Err(ProviderError::new("verification_failed", message, payload))
    }

    pub fn window_focus(window_handle_hash: &str) -> Result<JsonObject, ProviderError> {
        let Some((hwnd, owner)) = visual_target_by_hash(window_handle_hash) else {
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
            let rect = window_rect(hwnd);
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
        let same_owner = TargetIdentity::capture(hwnd) == Some(owner);
        if same_owner && let Some(info) = window_info(hwnd) {
            payload.insert("window".to_string(), Value::Object(info));
        }
        complete_window_action(payload, allowed, after_fg == hwnd, same_owner)
    }

    pub fn window_restore(window_handle_hash: &str) -> Result<JsonObject, ProviderError> {
        window_restore_with_options(window_handle_hash, false)
    }

    fn restore_state_satisfied(after: Option<&JsonObject>, restore_maximized: bool) -> bool {
        after.is_some_and(|info| info.get("minimized") == Some(&json!(false))
            && (!restore_maximized || info.get("maximized") == Some(&json!(false))))
    }

    pub fn window_restore_with_options(
        window_handle_hash: &str, restore_maximized: bool,
    ) -> Result<JsonObject, ProviderError> {
        let mut payload = action_payload("restore", window_handle_hash);
        payload.insert("restoreMaximized".into(), json!(restore_maximized));
        payload.insert("maximizedBefore".into(), Value::Null);
        payload.insert("maximizedAfter".into(), Value::Null);
        payload.insert("restoreApplied".into(), json!(false));
        payload.insert("dispatched".into(), json!(false));
        payload.insert("verified".into(), json!(false));
        payload.insert("windowIdentityMatched".into(), Value::Null);
        let Some((hwnd, owner)) = visual_target_by_hash(window_handle_hash) else {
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
        let was_maximized = unsafe { IsZoomed(hwnd) }.as_bool();
        // Sampling and dispatch are sequential, not atomic. Never dispatch after a known owner change.
        if TargetIdentity::capture(hwnd) != Some(owner) {
            return complete_window_action(payload, false, false, false);
        }
        payload.insert("maximizedBefore".into(), json!(was_maximized));
        let restore_recommended = was_minimized || (restore_maximized && was_maximized);
        if restore_recommended {
            // ShowWindow returns previous visibility, not acknowledgement of the requested state.
            let _ = unsafe { ShowWindow(hwnd, if restore_maximized { SW_SHOWNORMAL } else { SW_RESTORE }) };
        }
        // Use the same visible-window snapshot for verification and the returned state.
        let after = window_info(hwnd);
        let after_rect = window_rect(hwnd);
        let after_fg = unsafe { GetForegroundWindow() };
        let same_owner = TargetIdentity::capture(hwnd) == Some(owner);
        let restored = restore_state_satisfied(after.as_ref(), restore_maximized);
        let restore_applied = restore_recommended && restored && same_owner;
        let bounds_changed = before_rect.zip(after_rect).filter(|_| same_owner).map(|(b, a)| {
            b.left != a.left || b.top != a.top || b.right != a.right || b.bottom != a.bottom
        });

        payload.insert("restoreRecommended".to_string(), json!(restore_recommended));
        payload.insert("restoreApplied".to_string(), json!(restore_applied));
        payload.insert(
            "foregroundChanged".to_string(),
            json!(before_fg != after_fg),
        );
        payload.insert("boundsChanged".to_string(), json!(bounds_changed));
        if same_owner {
            payload.insert("before".into(), Value::Object(state_snapshot(before_rect, was_minimized)));
        } else {
            payload.insert("maximizedBefore".into(), Value::Null);
        }
        if same_owner && let Some(after) = after {
            payload.insert("maximizedAfter".into(), after.get("maximized").cloned().unwrap_or(Value::Null));
            payload.insert("after".to_string(), Value::Object(after));
        }
        complete_window_action(payload, restore_recommended, restored, same_owner)
    }

    pub fn window_isolation_inspect(
        window_handle_hash: Option<&str>,
    ) -> Result<JsonObject, ProviderError> {
        let window_handle_hash = window_handle_hash.filter(|s| !s.trim().is_empty());
        let target = json!({ "windowHandleHash": window_handle_hash })
            .as_object().cloned().unwrap_or_default();
        action_evidence::observe_action(&target, "windows-virtual-desktop", "metadata-query-unverified", |_| {
            let hwnd = match window_handle_hash {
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
            payload.insert("windowHandleHash".to_string(), json!(hash_handle_from_hwnd(hwnd)));
            payload.insert("window".to_string(), Value::Object(info));
            Ok(payload)
        })
    }

    pub(crate) fn move_to_parsed_desktop(
        window_handle_hash: &str,
        desktop_id: isolation::DesktopIdParts,
    ) -> Result<JsonObject, ProviderError> {
        let target = json!({ "windowHandleHash": window_handle_hash })
            .as_object().cloned().unwrap_or_default();
        let mut result = action_evidence::observe_action(
            &target, "windows-virtual-desktop", "virtual-desktop-id-readback", |progress| {
                let Some(hwnd) = find_window_by_hash(window_handle_hash) else {
                    let payload = json!({
                        "ok": false, "code": "target_not_found",
                        "message": "windowHandleHash did not match a current top-level window.",
                    }).as_object().cloned().unwrap_or_default();
                    return Err(ProviderError::new(
                        "target_not_found",
                        "windowHandleHash did not match a current top-level window.",
                        payload,
                    ));
                };
                isolation::move_window_to_virtual_desktop(hwnd, desktop_id, progress)
            },
        );
        let payload = match &mut result {
            Ok(data) => data,
            Err(err) => &mut err.payload,
        };
        payload.insert("windowHandleHash".to_string(), json!(window_handle_hash));
        payload.entry("desktopId".to_string()).or_insert_with(|| {
            let (d1, d2, d3, d4) = desktop_id;
            json!(isolation::format_uuid_parts(d1, d2, d3, d4))
        });
        isolation::finish_desktop_move(result)
    }

    #[cfg(test)]
    mod wake_tests {
        use super::*;

        #[test]
        fn window_action_requires_matching_state_and_owner_after_dispatch() {
            for action in ["focus", "restore"] {
                for (observed, same_owner) in [(false, true), (true, false), (false, false)] {
                    let err = complete_window_action(
                        action_payload(action, "fixture"), true, observed, same_owner,
                    ).unwrap_err();
                    assert_eq!(err.code, "verification_failed");
                    assert_eq!(err.payload["ok"], false);
                    assert_eq!(err.payload["dispatched"], true);
                    assert_eq!(err.payload["verified"], false);
                }
                for dispatched in [false, true] {
                    let result = complete_window_action(
                        action_payload(action, "fixture"), dispatched, true, true,
                    ).unwrap();
                    assert_eq!(result["verified"], true);
                    assert_eq!(result["dispatched"], dispatched);
                }
            }
        }

        #[test]
        fn restore_normal_requires_known_non_minimized_and_non_maximized_readback() {
            for minimized in [json!(false), json!(true), Value::Null] {
                for maximized in [json!(false), json!(true), Value::Null] {
                    let after = json!({"minimized":minimized,"maximized":maximized});
                    let after = after.as_object().unwrap();
                    assert_eq!(restore_state_satisfied(Some(after), false), minimized == false);
                    assert_eq!(restore_state_satisfied(Some(after), true), minimized == false && maximized == false);
                }
            }
            assert!(!restore_state_satisfied(None, false));
            assert!(!restore_state_satisfied(None, true));
            assert!(!restore_state_satisfied(Some(&JsonObject::new()), true));
            for dispatched in [false, true] {
                let error = complete_window_action(action_payload("restore", "fixture"), dispatched, true, false).unwrap_err();
                assert_eq!(error.payload["dispatched"], dispatched);
                assert_eq!(error.payload["verified"], false);
                assert_eq!(error.payload["windowIdentityMatched"], false);
            }
        }

        const OWNER: TargetIdentity = TargetIdentity { thread: 7, process: 11 };
        const LOST: [Option<TargetIdentity>; 3] = [
            None, Some(TargetIdentity { thread: 8, ..OWNER }), Some(TargetIdentity { process: 12, ..OWNER }),
        ];

        #[test]
        fn missing_initial_owner_blocks_restore_and_lowering() {
            let wake = restore_checked(None, || unreachable!(), || unreachable!(), || unreachable!(),
                || unreachable!(), || unreachable!());
            let mut receipt = JsonObject::new();
            wake.attach(&mut receipt);
            assert_eq!(receipt["minimizedWakeAttempted"], false);
            assert_eq!(receipt["minimizedWakeApplied"], false);
            assert_eq!(receipt["wakeTargetIdentityMatched"], Value::Null);
            assert_eq!(receipt["wakeTargetIdentityPhase"], "before_wake");
            assert!(!wake.restored_at_background_boundary());
        }

        #[test]
        fn lost_owner_during_minimized_sample_blocks_restore_and_lowering() {
            for observed in LOST {
                let wake = restore_checked(
                    Some(OWNER), || observed, || true, || unreachable!(),
                    || unreachable!(), || unreachable!(),
                );
                let mut receipt = JsonObject::new();
                wake.attach(&mut receipt);
                assert_eq!(receipt["wakeTargetIdentityPhase"], "before_wake");
                assert_eq!(receipt["wakeTargetIdentityMatched"], json!(observed.map(|_| false)));
                assert_eq!(receipt["minimizedWakeAttempted"], false);
                assert_eq!(receipt["minimizedWakeApplied"], false);
                assert_eq!(receipt["zOrderLowered"], false);
                assert!(receipt["wakeError"].is_string());
                assert!(!wake.restored_at_background_boundary());
                assert_eq!(wake.trusted_final_sample(Some(false)), None);
            }
        }

        #[test]
        fn lost_owner_blocks_lowering_or_invalidates_readback() {
            for observed in LOST {
                for before_lowering in [true, false] {
                    let mut samples = [
                        Some(OWNER), if before_lowering { observed } else { Some(OWNER) }, observed,
                    ].into_iter();
                    let mut minimized = [true, false].into_iter();
                    let mut restored = false;
                    let wake = restore_checked(Some(OWNER), || samples.next().unwrap(), || minimized.next().unwrap(),
                        || restored = true, || { assert!(!before_lowering); Ok(()) }, || (Some(true), None));
                    assert!(restored);
                    let mut receipt = JsonObject::new();
                    wake.attach(&mut receipt);
                    assert_eq!(receipt["wakeTargetIdentityScope"], "thread_process");
                    assert_eq!(receipt["wakeTargetIdentityMatched"], json!(observed.map(|_| false)));
                    assert_eq!(receipt["wakeTargetIdentityPhase"], if before_lowering { "before_lowering" } else { "readback" });
                    assert_eq!(receipt["minimizedWakeAttempted"], true);
                    assert_eq!(receipt["minimizedWakeApplied"], Value::Null);
                    assert_eq!(receipt["wokeFromMinimized"], Value::Null);
                    assert_eq!(receipt["zOrderLowered"], !before_lowering);
                    assert_eq!(receipt["wakeZOrderAtBottom"], Value::Null);
                    assert!(!wake.restored_at_background_boundary());
                }
            }
        }

        #[test]
        fn wake_while_still_minimized_reports_readback_without_replacing_lowering_failure() {
            for lower_error in [None, Some("lowering failed")] {
                let wake = restore_checked(Some(OWNER), || Some(OWNER), || true, || (),
                    || lower_error.map_or(Ok(()), |reason| Err(reason.to_string())), || (Some(true), None));
                let mut receipt = JsonObject::new();
                wake.attach(&mut receipt);
                assert_eq!(receipt["wakeTargetIdentityMatched"], true);
                assert_eq!(receipt["minimizedWakeApplied"], false);
                assert_eq!(receipt["zOrderLowered"], lower_error.is_none());
                assert_eq!(receipt["wakeZOrderAtBottom"], true);
                assert_eq!(receipt.get("wakeError"), Some(&json!(lower_error.unwrap_or(
                    "Window was still minimized at initial background wake readback."
                ))));
                assert!(!wake.restored_at_background_boundary());
            }
        }

        #[test]
        fn settling_requires_same_owner_and_restored_state_preserving_wake_history() {
            for observed in LOST.into_iter().chain([Some(OWNER)]) {
                for minimized_again in [true, false] {
                    let mut minimized = [true, false].into_iter();
                    let mut wake = restore_checked(Some(OWNER), || Some(OWNER), || minimized.next().unwrap(),
                        || (), || Ok(()), || (Some(true), None));
                    wake.foreground_preserved = Some(true);
                    wake.cursor_preserved = Some(true);
                    check_settled_target(&mut wake, OWNER, observed, minimized_again, (Some(true), None), SessionObservation {
                        foreground_preserved: Some(true), cursor_preserved: Some(true),
                    });
                    let mut receipt = JsonObject::new();
                    wake.attach(&mut receipt);
                    assert_eq!(receipt["wakeTargetIdentityPhase"], "after_settle");
                    assert_eq!(receipt["minimizedWakeApplied"], true);
                    assert_eq!(receipt["wakeZOrderAtBottom"], true);
                    assert_eq!(receipt["wakeSettledZOrder"]["atBottom"], json!((observed == Some(OWNER)).then_some(true)));
                    assert_eq!(receipt.get("wakeSettledMinimized"), Some(&json!((observed == Some(OWNER)).then_some(minimized_again))));
                    assert_eq!(wake.safe_to_continue(), observed == Some(OWNER) && !minimized_again);
                    assert_eq!(wake.trusted_final_sample(Some(minimized_again)),
                        (observed == Some(OWNER)).then_some(minimized_again));
                }
            }
        }

        #[test]
        fn settling_requires_fresh_bottom_placement_and_keeps_initial_boundary() {
            for (boundary, label) in [
                ((Some(true), None), "absolute_bottom"),
                ((Some(false), Some(true)), "immediate_shell_predecessor"),
                ((Some(false), Some(false)), "unconfirmed"),
                ((Some(false), None), "unconfirmed"),
                ((None, Some(true)), "unconfirmed"),
                ((None, None), "unconfirmed"),
            ] {
                let mut minimized = [true, false].into_iter();
                let mut wake = restore_checked(Some(OWNER), || Some(OWNER), || minimized.next().unwrap(),
                    || (), || Ok(()), || (Some(false), Some(true)));
                let mut first = JsonObject::new();
                wake.attach(&mut first);
                assert!(!first.contains_key("wakeSettledZOrder"));
                assert!(!first.contains_key("wakeSettledMinimized"));
                wake.foreground_preserved = Some(true);
                wake.cursor_preserved = Some(true);
                check_settled_target(&mut wake, OWNER, Some(OWNER), false, boundary, SessionObservation {
                    foreground_preserved: Some(true), cursor_preserved: Some(true),
                });
                let mut receipt = JsonObject::new();
                wake.attach(&mut receipt);
                assert_eq!(receipt["minimizedWakeApplied"], true);
                assert_eq!(receipt["wakeZOrderBoundary"], "immediate_shell_predecessor");
                assert_eq!(receipt["wakeSettledZOrder"], json!({
                    "atBottom": boundary.0, "aboveShell": boundary.1, "boundary": label,
                }));
                assert_eq!(wake.safe_to_continue(), label != "unconfirmed");
                assert_eq!(receipt.contains_key("wakeError"), label == "unconfirmed");
            }
        }

        #[test]
        fn settling_preserves_gaps_and_records_later_session_changes() {
            for last in [None, Some(true), Some(false)] {
                let mut minimized = [true, false].into_iter();
                let mut wake = restore_checked(Some(OWNER), || Some(OWNER), || minimized.next().unwrap(),
                    || (), || Ok(()), || (Some(true), None));
                check_settled_target(&mut wake, OWNER, Some(OWNER), false, (Some(true), None), SessionObservation {
                    foreground_preserved: last, cursor_preserved: last,
                });
                assert_eq!(wake.foreground_preserved, last.filter(|v| !v));
                assert_eq!(wake.cursor_preserved, last.filter(|v| !v));
                assert!(!wake.safe_to_continue());
            }
        }

        #[test]
        fn settling_requires_preserved_foreground_and_cursor_before_continuing() {
            let before = SessionSnapshot { foreground: Some(7), cursor: Some((3, 5)) };
            for foreground in [None, Some(7), Some(8)] {
                for cursor in [None, Some((3, 5)), Some((3, 6))] {
                    let mut minimized = [true, false].into_iter();
                    let mut wake = restore_checked(Some(OWNER), || Some(OWNER), || minimized.next().unwrap(),
                        || (), || Ok(()), || (Some(true), None));
                    wake.foreground_preserved = Some(true);
                    wake.cursor_preserved = Some(true);
                    assert!(wake.safe_to_continue());
                    let settled = SessionSnapshot { foreground, cursor };
                    check_settled_target(&mut wake, OWNER, Some(OWNER), false, (Some(true), None), settled.observation_since(before));
                    let mut receipt = JsonObject::new();
                    wake.attach(&mut receipt);
                    assert_eq!(receipt["wakeTargetIdentityPhase"], "after_settle");
                    assert_eq!(receipt["wakeTargetIdentityMatched"], true);
                    assert_eq!(receipt["minimizedWakeApplied"], true);
                    assert_eq!(receipt["wakeForegroundPreserved"], json!(foreground.map(|hwnd| hwnd == 7)));
                    assert_eq!(receipt["wakeCursorPreserved"], json!(cursor.map(|pos| pos == (3, 5))));
                    assert_eq!(wake.safe_to_continue(), settled == before);
                    assert_eq!(receipt.contains_key("wakeError"), settled != before);
                }
            }
        }
    }

    #[cfg(test)]
    mod geometry_evidence_tests {
        use super::*;

        impl WindowListPage {
            fn visit_visible(
                &mut self, read_pid: impl Fn() -> u32, read_title: impl FnOnce() -> Option<String>,
                read_class: impl Fn() -> String, describe: impl FnOnce(Option<String>, u32, String) -> JsonObject,
            ) -> bool {
                self.visit_window(read_pid, read_title, read_class, |_| panic!("unused process name"),
                    |title, pid, class, _| describe(title, pid, class))
            }

            fn visit(&mut self, title: Option<String>, describe: impl FnOnce(Option<String>) -> JsonObject) -> bool {
                self.visit_visible(|| 1, || title, String::new, |title, _, _| describe(title))
            }
        }

        #[test]
        fn window_list_process_name_matches_ascii_case_only_and_reuses_the_owner_sample() {
            let mut page = WindowListPage::new(1, true, None, Some(42), None)
                .with_process_name_filter(Some(" Éditor "));
            for name in ["Éditor ", " Éditor", " Éditor.exe ", " éditor ", " Éditor2 "] {
                assert!(page.visit_window(|| 42, || None, || panic!(), |_| name.into(), |_, _, _, _| panic!()));
            }
            let pid_reads = std::cell::Cell::new(0);
            assert!(page.visit_window(
                || { pid_reads.set(pid_reads.get() + 1); 42 }, || None, String::new,
                |pid| { assert_eq!(pid, 42); " ÉDITOR ".into() },
                |_, pid, _, name| JsonObject::from_iter([("processId".into(), json!(pid)), ("processName".into(), json!(name))]),
            ));
            assert_eq!(pid_reads.get(), 1);
            assert_eq!(page.windows, [json!({"processId":42, "processName":" ÉDITOR "})]);
            assert!(page.observation_completed());
            assert!(!page.visit_window(|| 42, || None, || panic!(), |_| " Éditor ".into(), |_, _, _, _| panic!()));
            assert!(page.truncated);
        }

        #[test]
        fn window_list_process_name_unknown_only_affects_possible_matches() {
            let mut page = WindowListPage::new(1, false, Some(TitleFilter::contains("Report")), None, Some("Editor"))
                .with_process_name_filter(Some("editor"));
            // Reject cheap mismatches before opening a process, even when another field is missing.
            assert!(page.visit_visible(|| panic!(), || Some("Other".into()), || panic!(), |_, _, _| panic!()));
            assert!(page.visit_visible(|| panic!(), || None, || "Other".into(), |_, _, _| panic!()));
            assert!(page.visit_window(|| 42, || None, String::new, |_| "other".into(), |_, _, _, _| panic!()));
            assert!(page.observation_completed());
            for pid in [0, 42] {
                assert!(page.visit_window(|| pid, || Some("Report".into()), || "Editor".into(),
                    |_| String::new(), |_, _, _, _| panic!()));
            }
            assert!(page.windows.is_empty());
            assert!(page.title_filter_complete && page.process_id_filter_complete && page.class_name_filter_complete);
            assert!(!page.process_name_filter_complete);
            assert!(page.visit_window(|| 42, || Some("Report".into()), || "Editor".into(),
                |_| "editor".into(), |_, _, _, _| JsonObject::new()));
            assert_eq!(page.windows.len(), 1);
            assert!(!page.truncated);
            assert!(!page.observation_completed());
        }

        #[test]
        fn window_wait_process_name_filters_before_limit_but_keeps_unknown_samples() {
            let mut page = WindowListPage::for_wait(None, None, None).with_process_name_filter(Some("editor"));
            for _ in 0..201 {
                assert!(page.visit_window(|| 7, || None, || panic!(), |_| "editor-old".into(), |_, _, _, _| panic!()));
            }
            for name in ["", "Editor"] {
                let reads = std::cell::Cell::new(0);
                assert!(page.visit_window(
                    || { reads.set(reads.get() + 1); 42 }, || None, String::new,
                    |pid| { assert_eq!(pid, 42); name.into() },
                    |_, _, _, sample| JsonObject::from_iter([("processName".into(), json!(sample))]),
                ));
                assert_eq!(reads.get(), 1);
            }
            assert_eq!(page.windows, [json!({"processName":""}), json!({"processName":"Editor"})]);
            assert!(page.observation_completed());
        }

        #[test]
        fn window_list_class_filter_counts_only_exact_matches_and_reuses_the_sample() {
            let mut page = WindowListPage::new(1, true, None, None, Some("Editor"));
            for class in ["editor", "Editor2", " Editor", "Editor "] {
                assert!(page.visit_visible(|| panic!(), || None, || class.into(), |_, _, _| panic!()));
            }
            let reads = std::cell::Cell::new(0);
            assert!(page.visit_visible(|| 42, || None, || {
                reads.set(reads.get() + 1);
                "Editor".into()
            }, |_, _, class| JsonObject::from_iter([("className".into(), json!(class))])));
            assert_eq!(reads.get(), 1);
            assert_eq!(page.windows, [json!({"className":"Editor"})]);
            assert!(page.observation_completed());
            assert!(!page.visit_visible(|| panic!(), || None, || "Editor".into(), |_, _, _| panic!()));
            assert!(page.truncated);
            assert!(!page.observation_completed());
        }

        #[test]
        fn window_list_only_marks_unreadable_selectors_on_possible_class_matches() {
            let mut page = WindowListPage::new(1, false, Some(TitleFilter::contains("Report")), Some(42), Some("Editor"));
            assert!(page.visit_visible(|| 41, || panic!(), || panic!(), |_, _, _| panic!()));
            assert!(page.visit_visible(|| 0, || Some("other".into()), || panic!(), |_, _, _| panic!()));
            assert!(page.visit_visible(|| 0, || None, || "Other".into(), |_, _, _| panic!()));
            assert!(page.observation_completed());
            assert!(page.visit_visible(|| 42, || Some("REPORT".into()), String::new, |_, _, _| panic!()));
            assert!(page.windows.is_empty());
            assert!(page.title_filter_complete && page.process_id_filter_complete);
            assert!(!page.class_name_filter_complete);
            assert!(!page.observation_completed());
            assert!(page.visit_visible(|| 42, || Some("Report".into()), || "Editor".into(), |_, _, _| JsonObject::new()));
            assert_eq!(page.windows.len(), 1);
            assert!(!page.truncated);
            assert!(!page.observation_completed());
        }

        #[test]
        fn window_wait_skips_known_class_mismatches_but_keeps_unreadable_candidates() {
            let mut page = WindowListPage::for_wait(None, None, Some("Editor"));
            for _ in 0..201 {
                assert!(page.visit_visible(|| panic!(), || None, || "Other".into(), |_, _, _| panic!()));
            }
            for class in ["", "Editor"] {
                assert!(page.visit_visible(|| 42, || None, || class.into(), |_, _, name| {
                    JsonObject::from_iter([("className".into(), json!(name))])
                }));
            }
            assert_eq!(page.windows, [json!({"className":""}), json!({"className":"Editor"})]);
            assert!(page.observation_completed());
        }

        #[test]
        fn window_wait_filters_processes_before_title_reads_and_the_candidate_limit() {
            let mut page = WindowListPage::for_wait(Some(TitleFilter::contains("report")), Some(42), None);
            for _ in 0..201 {
                assert!(page.visit_visible(|| 41, || panic!("wrong process"), String::new, |_, _, _| panic!()));
            }
            for pid in [0, 42] {
                let reads = std::cell::Cell::new(0);
                assert!(page.visit_visible(
                    || { reads.set(reads.get() + 1); pid }, || Some("Report".into()),
                    String::new, |_, sampled_pid, _| JsonObject::from_iter([("processId".into(), json!(sampled_pid))]),
                ));
                assert_eq!(reads.get(), 1);
            }
            assert!(!page.truncated);
            assert_eq!(page.windows, [json!({"processId": 0}), json!({"processId": 42})]);

            let mut list = WindowListPage::new(1, true, Some(TitleFilter::contains("report")), None, None);
            assert!(list.visit_visible(|| panic!("unused PID"), || Some("other".into()), String::new, |_, _, _| panic!()));
        }

        #[test]
        fn window_list_counts_only_confirmed_process_and_title_matches_toward_the_limit() {
            let mut page = WindowListPage::new(1, false, Some(TitleFilter::contains("Report")), Some(42), None);
            assert!(page.visit_visible(|| 41, || panic!("wrong owner"), String::new, |_, _, _| panic!()));
            for pid in [0, 42] {
                assert!(page.visit_visible(|| pid, || Some("Other".into()), String::new, |_, _, _| panic!()));
            }
            assert!(page.process_id_filter_complete);
            assert!(page.visit_visible(|| 42, || Some("REPORT".into()), String::new, |_, pid, _| {
                JsonObject::from_iter([("processId".into(), json!(pid))])
            }));
            assert!(page.visit_visible(|| 0, || Some("Report".into()), String::new, |_, _, _| panic!("unknown owner")));
            assert!(!page.process_id_filter_complete);
            assert!(page.title_filter_complete);
            assert!(!page.truncated);
            assert!(!page.visit_visible(|| 42, || Some("Report".into()), String::new, |_, _, _| panic!("over limit")));
            assert!(page.truncated);
            assert_eq!(page.windows, [json!({"processId": 42})]);
        }

        #[test]
        fn window_list_excludes_unknown_process_ids_even_when_all_titles_are_accepted() {
            let mut page = WindowListPage::new(1, true, None, Some(42), None);
            assert!(page.visit_visible(|| 0, || None, String::new, |_, _, _| panic!("unknown owner")));
            assert!(page.windows.is_empty());
            assert!(!page.process_id_filter_complete);
            assert!(page.title_filter_complete);
            assert!(page.visit_visible(|| 42, || None, String::new, |_, _, _| JsonObject::new()));
            assert_eq!(page.windows.len(), 1);
            assert!(!page.truncated);
        }

        #[test]
        fn window_list_and_wait_apply_the_complete_title_before_limits() {
            let exact = || Some(TitleFilter::Exact(" Save ".into()));
            let mut list = WindowListPage::new(1, true, exact(), None, None);
            let mut wait = WindowListPage::for_wait(exact(), None, None);
            for page in [&mut list, &mut wait] {
                for title in ["Save", " save ", " Save As "].into_iter().cycle().take(201) {
                    assert!(page.visit(Some(title.into()), |_| panic!("nonmatching title")));
                }
                assert!(page.visit(Some(" Save ".into()), |_| JsonObject::new()));
                assert_eq!(page.windows.len(), 1);
                assert!(page.observation_completed());
            }
            assert!(list.visit(None, |_| panic!("unknown title")));
            assert!(!list.title_filter_complete);
            assert!(!list.truncated);
            assert!(!list.visit(Some(" Save ".into()), |_| panic!("beyond limit")));
            assert!(list.truncated);
            assert!(wait.visit(None, |_| JsonObject::new()));
            assert_eq!(wait.windows.len(), 2);
        }

        #[test]
        fn window_wait_filters_unrelated_titles_before_the_candidate_limit() {
            let mut page = WindowListPage::for_wait(Some(TitleFilter::contains("报告 Key")), None, None);
            for _ in 0..200 {
                assert!(page.visit(Some("other".into()), |_| panic!("unrelated window")));
            }
            assert!(page.windows.is_empty());
            assert!(!page.truncated);
            assert!(page.visit(Some("报告 KEY - Editor".into()), |title| {
                JsonObject::from_iter([("title".into(), json!(title))])
            }));
            assert_eq!(page.windows, [json!({"title": "报告 KEY - Editor"})]);
            assert!(!page.truncated);
            assert!(page.title_filter_complete);
        }

        #[test]
        fn window_wait_keeps_unreadable_title_candidates_for_other_selectors() {
            let mut page = WindowListPage::for_wait(Some(TitleFilter::contains("key")), None, None);
            assert!(page.visit(None, |title| {
                JsonObject::from_iter([("titleReadComplete".into(), json!(title.is_some()))])
            }));
            assert_eq!(page.windows, [json!({"titleReadComplete": false})]);
            assert!(page.title_filter_complete);
            for _ in 1..200 {
                assert!(page.visit(Some("key".into()), |_| JsonObject::new()));
            }
            assert!(page.visit(Some("other".into()), |_| panic!("unrelated window")));
            assert!(!page.truncated);
            assert!(!page.visit(None, |_| panic!("over limit")));
            assert!(page.truncated);
        }

        #[test]
        fn window_list_filters_before_limit_and_reads_metadata_only_for_returned_matches() {
            let mut page = WindowListPage::new(1, true, Some(TitleFilter::contains("文档 KEY")), None, None);
            for title in ["", "unrelated", "文档key", "key"] {
                assert!(page.visit(Some(title.into()), |_| panic!("unmatched window")));
            }
            assert!(page.visit(Some("A 文档 Key - Editor".into()), |title| {
                JsonObject::from_iter([("title".into(), json!(title))])
            }));
            assert!(page.visit(Some("other".into()), |_| panic!("unmatched window")));
            assert_eq!(page.windows, [json!({"title": "A 文档 Key - Editor"})]);
            assert!(page.title_filter_complete);
            assert!(!page.truncated);
            assert!(!page.visit(Some("文档 KEY".into()), |_| panic!("over limit")));
            assert!(page.truncated);
            assert_eq!(page.windows.len(), 1);
        }

        #[test]
        fn window_list_offset_skips_only_confirmed_matches_before_the_page_limit() {
            let mut page = WindowListPage::new(1, false, Some(TitleFilter::contains("report")), None, None)
                .with_offset(2);
            for title in [Some("Report A"), None, Some("other"), Some("REPORT B")] {
                assert!(page.visit_visible(|| panic!("unused PID"), || title.map(str::to_owned),
                    || panic!("unused class"), |_, _, _| panic!("skipped window")));
            }
            assert!(page.windows.is_empty());
            assert!(!page.title_filter_complete);
            assert!(page.visit(Some("Report C".into()), |title| {
                JsonObject::from_iter([("title".into(), json!(title))])
            }));
            assert!(page.visit(None, |_| panic!("unknown title")));
            assert!(page.visit(Some("other".into()), |_| panic!("unmatched window")));
            assert!(!page.truncated);
            assert!(!page.observation_completed());
            assert!(!page.visit(Some("Report D".into()), |_| panic!("over limit")));
            assert!(page.truncated);
            assert_eq!(page.windows, [json!({"title":"Report C"})]);
        }

        #[test]
        fn window_list_offset_at_or_beyond_last_match_returns_a_complete_empty_page() {
            for offset in [1, 2, usize::MAX] {
                let mut page = WindowListPage::new(1, true, None, Some(42), Some("Editor"))
                    .with_process_name_filter(Some("editor")).with_offset(offset);
                for name in ["other", "EDITOR"] {
                    assert!(page.visit_window(|| 42, || None, || "Editor".into(), |_| name.into(),
                        |_, _, _, _| panic!("outside page")));
                }
                assert!(page.windows.is_empty());
                assert!(!page.truncated);
                assert!(page.observation_completed());
            }
        }

        #[test]
        fn window_list_unknown_title_is_not_a_negative_match_or_a_truncation() {
            for include_untitled in [true, false] {
                let mut page = WindowListPage::new(1, include_untitled, Some(TitleFilter::contains("key")), None, None);
                assert!(page.visit(None, |_| panic!("unknown title")));
                assert!(page.windows.is_empty());
                assert!(!page.title_filter_complete);
                assert!(page.visit(Some("KEY".into()), |_| JsonObject::new()));
                assert_eq!(page.windows.len(), 1);
                assert!(!page.title_filter_complete);
                assert!(!page.truncated);
            }
            let mut all = WindowListPage::new(1, true, None, None, None);
            assert!(all.visit(None, |_| JsonObject::new()));
            assert_eq!(all.windows.len(), 1);
            assert!(all.title_filter_complete);
            let mut titled = WindowListPage::new(1, false, None, None, None);
            assert!(titled.visit(Some(" ".into()), |_| panic!("blank title")));
            assert!(titled.title_filter_complete);
            assert!(titled.visit(None, |_| panic!("unknown title")));
            assert!(!titled.title_filter_complete);
        }

        #[test]
        fn window_title_retries_a_full_buffer_without_accepting_a_truncated_prefix() {
            let mut calls = 0;
            let title = read_title(|buffer| {
                calls += 1;
                if calls == 1 {
                    return Some(buffer.len() - 1);
                }
                let text: Vec<_> = "Longer KEY".encode_utf16().collect();
                buffer[..text.len()].copy_from_slice(&text);
                Some(text.len())
            });
            assert_eq!(title.as_deref(), Some("Longer KEY"));
            assert_eq!(calls, 2);
            assert_eq!(read_title(|buffer| Some(buffer.len() - 1)), None);
            assert_eq!(read_title(|_| None), None);
            assert_eq!(read_title(|_| Some(0)), Some(String::new()));
        }

        #[test]
        fn hash_lookup_predicate_reads_visibility_only_for_the_matching_candidate() {
            let hwnd = HWND(42_isize as *mut std::ffi::c_void);
            let requested = hash_handle_from_hwnd(hwnd);
            let calls = std::cell::Cell::new(0);
            assert!(!matches_visible_window_hash(hwnd, "not-the-requested-hash", |_| {
                calls.set(calls.get() + 1);
                true
            }));
            assert_eq!(calls.get(), 0);
            assert!(matches_visible_window_hash(hwnd, &requested, |candidate| {
                assert_eq!(candidate, hwnd);
                calls.set(calls.get() + 1);
                true
            }));
            assert_eq!(calls.get(), 1);
            assert!(!matches_visible_window_hash(hwnd, &requested, |_| {
                calls.set(calls.get() + 1);
                false
            }));
            assert_eq!(calls.get(), 2);
        }

        #[test]
        fn missing_window_bounds_preserve_state_without_fabricating_a_zero_rectangle() {
            let missing = state_snapshot(None, true);
            assert!(missing.get("bounds").is_none());
            assert_eq!(missing["geometryComplete"], json!(false));
            assert_eq!(missing["geometryErrors"], json!(["window_rect_unavailable"]));
            assert_eq!(missing["windowState"], json!("minimized"));
            let known = state_snapshot(Some(RECT {
                left: -200, top: -100, right: 120, bottom: 140,
            }), false);
            assert_eq!(known["geometryComplete"], json!(true));
            assert_eq!(known["bounds"]["left"], json!(-200));
            assert_eq!(known["geometryCoordinateSpace"], json!("physical_screen"));
            assert!(known.get("geometryErrors").is_none());
        }
    }
}

#[cfg(windows)]
pub(crate) use imp::{
    FrameIdentity, TargetIdentity, VisualTarget, visual_target_by_hash, wake_interaction_target,
    recheck_wake_target, wake_owned_target, wake_shared_window_background,
};

#[cfg(windows)]
pub(crate) use imp::{window_list_filtered, window_wait_candidates};

#[cfg(windows)]
pub use imp::{
    cursor_pos, find_window_by_hash, foreground_hwnd_raw,
    hash_handle_from_hwnd, hwnd_raw, is_window_minimized, wake_minimized_window_background,
    wake_window_by_hash_background, window_active, window_focus, window_info,
    window_isolation_inspect, window_list, window_list_by_hash, window_rect,
    window_restore, window_restore_with_options, window_title,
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
pub(crate) fn window_list_filtered(
    limit: usize, _offset: usize, include_untitled: bool, _filters: WindowFilters<'_>,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    window_list(limit, include_untitled)
}

#[cfg(not(windows))]
pub(crate) fn window_wait_candidates(
    _title_filter: Option<TitleFilter>, _process_id: Option<u32>,
    _class_name: Option<&str>, _process_name_filter: Option<&str>,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    window_list(200, true)
}

#[cfg(not(windows))]
pub fn window_list_by_hash(
    _window_handle_hash: &str,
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
    window_handle_hash: &str,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    window_restore_with_options(window_handle_hash, false)
}

#[cfg(not(windows))]
pub fn window_restore_with_options(
    _window_handle_hash: &str, _restore_maximized: bool,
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

pub fn window_move_to_virtual_desktop(
    window_handle_hash: &str,
    desktop_id: &str,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    let Some(parts) = super::isolation::parse_uuid_parts(desktop_id) else {
        return Err(crate::providers::ProviderError::new(
            "validation_failed", "desktopId must be a UUID (xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx).",
            JsonObject::from_iter([
                ("inputPath".to_string(), json!("$.desktopId")),
                ("dispatched".to_string(), json!(false)),
                ("verified".to_string(), json!(false)),
            ]),
        ));
    };
    move_to_parsed_desktop(window_handle_hash, parts)
}

#[cfg(windows)]
pub(crate) use imp::move_to_parsed_desktop;

#[cfg(not(windows))]
pub(crate) fn move_to_parsed_desktop(
    _window_handle_hash: &str,
    _desktop_id: super::isolation::DesktopIdParts,
) -> Result<JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "Virtual desktop window migration is only available on Windows.",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn physical_cursor_samples_restore_an_unaware_host_without_moving_the_cursor() {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::UI::HiDpi::{
            AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT,
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, DPI_AWARENESS_CONTEXT_UNAWARE,
            GetThreadDpiAwarenessContext, SetThreadDpiAwarenessContext,
        };
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
        use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetPhysicalCursorPos};

        struct HostDpi(DPI_AWARENESS_CONTEXT);
        impl Drop for HostDpi {
            fn drop(&mut self) {
                let _ = unsafe { SetThreadDpiAwarenessContext(self.0) };
            }
        }
        let previous = unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
        };
        assert!(!previous.0.is_null());
        let host = HostDpi(previous);
        let read_point = || {
            let mut point = POINT::default();
            unsafe { GetPhysicalCursorPos(&mut point) }.unwrap();
            (point.x, point.y)
        };
        let read_input_tick = || {
            let mut input = LASTINPUTINFO {
                cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
                ..Default::default()
            };
            assert!(unsafe { GetLastInputInfo(&mut input) }.as_bool());
            input.dwTime
        };
        let physical_before = read_point();
        let foreground_before = unsafe { GetForegroundWindow() };
        assert!(!foreground_before.0.is_null());
        let input_before = read_input_tick();
        assert!(!unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_UNAWARE)
        }.0.is_null());
        let host_point = read_point();
        let normalized_snapshot = SessionSnapshot::capture();
        let normalized = normalized_snapshot.cursor;
        assert!(unsafe {
            AreDpiAwarenessContextsEqual(
                GetThreadDpiAwarenessContext(), DPI_AWARENESS_CONTEXT_UNAWARE,
            )
        }.as_bool(), "sampling changed the unaware host context");
        assert!(!unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
        }.0.is_null());
        let physical_after = read_point();
        let foreground_after = unsafe { GetForegroundWindow() };
        let input_after = read_input_tick();
        eprintln!(
            "Cursor sampler acceptance: host raw={host_point:?}; normalized={normalized:?}; PMv2 physical {physical_before:?} -> {physical_after:?}; foreground {foreground_before:?} -> {foreground_after:?}; input ticks {input_before} -> {input_after}."
        );
        assert_eq!(normalized_snapshot.foreground, Some(foreground_before.0 as isize));
        assert_eq!(normalized, Some(physical_before));
        assert_eq!(physical_after, physical_before, "physical cursor endpoints changed");
        assert_eq!(foreground_after, foreground_before, "foreground endpoints changed");
        assert_eq!(input_after, input_before, "input tick changed during cursor sampling");
        drop(host);
        assert!(unsafe {
            AreDpiAwarenessContextsEqual(GetThreadDpiAwarenessContext(), previous)
        }.as_bool(), "original host context was not restored");
    }

    #[test]
    fn session_observations_require_samples_and_preserve_changed_state() {
        let before = SessionSnapshot { foreground: Some(1), cursor: Some((20, 30)) };
        let mut payload = JsonObject::new();
        before.observation_since(before).attach(&mut payload, true);
        assert_eq!(payload["backgroundSafe"], json!(true));
        assert_eq!(payload["foregroundPreserved"], json!(true));
        assert_eq!(payload["cursorPreserved"], json!(true));

        let after = SessionSnapshot { foreground: Some(2), cursor: Some((20, 40)) };
        after.observation_since(before).attach(&mut payload, true);
        assert_eq!(payload["backgroundSafe"], json!(false));
        assert_eq!(payload["foregroundPreserved"], json!(false));
        assert_eq!(payload["cursorPreserved"], json!(false));
        assert_eq!(payload["sessionObservationReason"], json!("user_session_changed_during_operation"));

        let mut unknown = JsonObject::new();
        SessionSnapshot::default().observation_since(SessionSnapshot::default()).attach(&mut unknown, true);
        assert_eq!(unknown["foregroundPreserved"], serde_json::Value::Null);
        assert_eq!(unknown["cursorPreserved"], serde_json::Value::Null);
        assert_eq!(unknown["backgroundSafe"], json!(false));
    }

    #[cfg(windows)]
    #[test]
    fn nested_session_observations_preserve_prior_false_and_unknown_samples() {
        for (prior, outer, expected) in [
            (Some(json!(false)), Some(true), Some(false)),
            (Some(json!(null)), Some(true), None),
            (Some(json!(true)), None, None),
            (Some(json!(true)), Some(false), Some(false)),
            (None, Some(true), Some(true)),
        ] {
            let mut payload = JsonObject::new();
            if let Some(prior) = prior {
                payload.insert("foregroundPreserved".to_string(), prior.clone());
                payload.insert("cursorPreserved".to_string(), prior);
            }
            payload.insert("wgcCleanup".to_string(), json!({"resourceReleaseVerified":false}));
            payload.insert("minimizedWakeApplied".to_string(), json!(true));
            payload.insert("windowStateChanged".to_string(), json!(true));
            SessionObservation {
                foreground_preserved: outer, cursor_preserved: outer,
            }.attach_with_prior(&mut payload, true);
            assert_eq!(payload["foregroundPreserved"], json!(expected));
            assert_eq!(payload["cursorPreserved"], json!(expected));
            assert_eq!(payload["backgroundSafe"], json!(expected == Some(true)));
            assert_eq!(payload["wgcCleanup"]["resourceReleaseVerified"], json!(false));
            assert_eq!(payload["minimizedWakeApplied"], json!(true));
            assert_eq!(payload["windowStateChanged"], json!(true));
        }
        let mut payload = json!({"foregroundPreserved":true,"cursorPreserved":true})
            .as_object().unwrap().clone();
        SessionObservation {
            foreground_preserved: Some(true), cursor_preserved: Some(true),
        }.attach_with_prior(&mut payload, false);
        assert_eq!(payload["backgroundSafe"], json!(false));
    }

    #[test]
    fn wake_failure_retains_already_changed_window_state() {
        let wake = BackgroundWakeOutcome {
            identity_phase: WakeIdentityPhase::Readback, identity_matched: Some(true),
            was_minimized: true, still_minimized: false, foreground_preserved: Some(true), cursor_preserved: Some(true),
            applied: true, z_order_lowered: false, z_order_at_bottom: Some(true),
            z_order_above_shell: None, settled_z_order: (None, None),
            error: Some("Z-order failure".to_string()),
        };
        assert!(!wake.safe_to_continue());
        let mut payload = JsonObject::new();
        wake.attach(&mut payload);
        assert_eq!(payload["windowStateChanged"], json!(true));
        assert_eq!(payload["wokeFromMinimized"], json!(true));
        assert_eq!(payload["zOrderLowered"], json!(false));
        assert_eq!(payload["wakeZOrderAtBottom"], json!(true));
        assert_eq!(payload["wakeError"], json!("Z-order failure"));
    }

    #[test]
    fn wake_requires_observed_foreground_preservation() {
        let mut wake = BackgroundWakeOutcome {
            identity_phase: WakeIdentityPhase::Readback, identity_matched: Some(true),
            was_minimized: true, still_minimized: false, foreground_preserved: None, cursor_preserved: Some(true),
            applied: true, z_order_lowered: true, z_order_at_bottom: Some(true), error: None,
            z_order_above_shell: None, settled_z_order: (None, None),
        };
        assert!(!wake.safe_to_continue());
        let mut payload = JsonObject::new();
        wake.attach(&mut payload);
        assert_eq!(payload["wakeForegroundPreserved"], serde_json::Value::Null);
        assert_eq!(payload["wokeFromMinimized"], json!(true));
        wake.foreground_preserved = Some(false);
        assert!(!wake.safe_to_continue());
        wake.foreground_preserved = Some(true);
        assert!(wake.safe_to_continue());
        for cursor in [None, Some(false), Some(true)] {
            wake.cursor_preserved = cursor;
            wake.attach(&mut payload);
            assert_eq!(payload["wakeCursorPreserved"], json!(cursor));
            assert_eq!(wake.safe_to_continue(), cursor == Some(true));
        }
    }

    #[test]
    fn wake_requires_z_order_readback_in_addition_to_api_acknowledgment() {
        let mut wake = BackgroundWakeOutcome {
            identity_phase: WakeIdentityPhase::Readback, identity_matched: Some(true),
            was_minimized: true, still_minimized: false, foreground_preserved: Some(true), cursor_preserved: Some(true),
            applied: true, z_order_lowered: true, z_order_at_bottom: None, error: None,
            z_order_above_shell: None, settled_z_order: (None, None),
        };
        for observed in [None, Some(false)] {
            wake.z_order_at_bottom = observed;
            assert!(!wake.safe_to_continue());
            let mut payload = JsonObject::new();
            wake.attach(&mut payload);
            assert_eq!(payload["zOrderLowered"], json!(true));
            assert_eq!(payload["wakeZOrderAtBottom"], json!(observed));
            assert_eq!(
                payload["wakeZOrderObservationScope"],
                json!("non_topmost_top_level_absolute_or_immediate_shell_neighbor_snapshot"),
            );
            assert_eq!(payload["minimizedWakeApplied"], json!(true));
        }
        wake.z_order_at_bottom = Some(true);
        assert!(wake.safe_to_continue());
        wake.still_minimized = true;
        assert!(!wake.safe_to_continue());
    }

    #[test]
    fn wake_keeps_absolute_miss_and_requires_confirmed_immediate_shell_boundary() {
        let mut wake = BackgroundWakeOutcome {
            identity_phase: WakeIdentityPhase::Readback, identity_matched: Some(true),
            was_minimized: true, still_minimized: false, foreground_preserved: Some(true), cursor_preserved: Some(true),
            applied: true, z_order_lowered: true, z_order_at_bottom: Some(false),
            z_order_above_shell: None, settled_z_order: (None, None), error: None,
        };
        for absolute in [None, Some(false)] {
            for above_shell in [None, Some(false)] {
                wake.z_order_at_bottom = absolute;
                wake.z_order_above_shell = above_shell;
                assert!(!wake.safe_to_continue());
            }
        }
        wake.z_order_above_shell = Some(true);
        wake.z_order_at_bottom = None;
        assert!(!wake.safe_to_continue(), "an unknown absolute sample must not qualify");
        wake.z_order_at_bottom = Some(false);
        assert!(wake.safe_to_continue());
        let mut payload = JsonObject::new();
        wake.attach(&mut payload);
        assert_eq!(payload["wakeZOrderAtBottom"], json!(false));
        assert_eq!(payload["wakeZOrderAboveShell"], json!(true));
        assert_eq!(payload["wakeZOrderBoundary"], json!("immediate_shell_predecessor"));
        for foreground in [None, Some(false)] {
            wake.foreground_preserved = foreground;
            assert!(!wake.safe_to_continue());
        }
        wake.foreground_preserved = Some(true);
        wake.z_order_lowered = false;
        assert!(!wake.safe_to_continue());
        wake.z_order_lowered = true;
        wake.still_minimized = true;
        assert!(!wake.safe_to_continue());
    }

    #[cfg(windows)]
    #[test]
    fn live_background_wake_reads_absolute_bottom_or_actual_shell_neighbors() {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, GetShellWindow, GetWindow, GW_HWNDLAST,
            GW_HWNDNEXT, GW_HWNDPREV, ShowWindow, SW_SHOWMINNOACTIVE, SW_SHOWNOACTIVATE,
            WS_EX_NOACTIVATE, WS_OVERLAPPEDWINDOW,
        };
        use windows::core::w;

        struct Window(HWND);
        impl Drop for Window {
            fn drop(&mut self) {
                let _ = unsafe { DestroyWindow(self.0) };
            }
        }
        let before = SessionSnapshot::capture();
        let target = Window(unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE, w!("STATIC"), w!("WCM Shell boundary acceptance"),
                WS_OVERLAPPEDWINDOW, 140, 140, 120, 80, None, None, None, None,
            )
        }.unwrap());
        let _ = unsafe { ShowWindow(target.0, SW_SHOWNOACTIVATE) };
        let _ = unsafe { ShowWindow(target.0, SW_SHOWMINNOACTIVE) };
        let wake = wake_minimized_window_background(target.0);
        assert!(wake.was_minimized && wake.applied && wake.z_order_lowered, "{wake:?}");
        if wake.z_order_at_bottom == Some(true) {
            assert_eq!(unsafe { GetWindow(target.0, GW_HWNDLAST) }.unwrap(), target.0);
            assert_eq!(wake.z_order_above_shell, None);
        } else {
            assert_eq!(wake.z_order_at_bottom, Some(false), "{wake:?}");
            assert_eq!(wake.z_order_above_shell, Some(true), "{wake:?}");
            let shell = unsafe { GetShellWindow() };
            assert!(!shell.is_invalid());
            assert_eq!(unsafe { GetWindow(target.0, GW_HWNDLAST) }.unwrap(), shell);
            assert_eq!(unsafe { GetWindow(target.0, GW_HWNDNEXT) }.unwrap(), shell);
            assert_eq!(unsafe { GetWindow(shell, GW_HWNDPREV) }.unwrap(), target.0);
        }
        let mut evidence = JsonObject::new();
        wake.attach(&mut evidence);
        drop(target);
        SessionSnapshot::capture().observation_since(before).attach(&mut evidence, true);
        eprintln!("background-wake-shell-boundary={}", json!({
            "wake":evidence,
            "bottomOrShellNeighborsIndependentlyChecked":true,
            "strictContinuousSessionAcceptancePerformed":false,
            "realApplicationAcceptancePerformed":false,
        }));
    }
}
