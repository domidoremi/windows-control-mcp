//! Background non-intrusive Win32 mouse and keyboard interaction engine.
//!
//! Dispatches mouse actions (click, right-click, middle-click, double-click, long-press,
//! smooth drag, hover, vertical/horizontal scroll) and keyboard/Unicode text input directly
//! to a target window or child control `HWND` via Win32 messages, without global input or
//! cursor APIs. Application acceptance and observed session effects require validation.

use serde_json::json;

/// Mouse button for background pointer actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MouseButton {
    #[default]
    Left,
    Right,
    Middle,
}

impl MouseButton {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("right") => Self::Right,
            Some("middle") => Self::Middle,
            _ => Self::Left,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Middle => "middle",
        }
    }
}

/// Coordinate space for point-based background actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CoordSpace {
    /// Physical screen coordinates (automatically mapped via hit-test to child client coords).
    #[default]
    Screen,
    /// Physical pixels relative to the top-level target window's client area.
    Client,
}

impl CoordSpace {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("client") => Self::Client,
            _ => Self::Screen,
        }
    }
}

/// Pack already validated signed 16-bit client/screen coordinates into Win32 `LPARAM`.
pub fn pack_lparam_xy(x: i32, y: i32) -> isize {
    let lo = (x as i16 as u16) as usize;
    let hi = ((y as i16 as u16) as usize) << 16;
    (lo | hi) as isize
}

/// Validate message coordinates before a provider starts posting its sequence.
#[cfg(any(windows, test))]
pub(crate) fn checked_message_lparam(
    x: i32,
    y: i32,
    message_space: CoordSpace,
) -> Result<isize, crate::providers::ProviderError> {
    let (Ok(message_x), Ok(message_y)) = (i16::try_from(x), i16::try_from(y)) else {
        let message = "Win32 message coordinates must fit signed 16-bit values.";
        let mut err = message_range_error(message, "message_coordinate_out_of_range");
        err.payload.extend([
            ("messagePoint".to_string(), json!({ "x": x, "y": y })),
            ("messageCoordSpace".to_string(), json!(match message_space {
                CoordSpace::Client => "client",
                CoordSpace::Screen => "screen",
            })),
            ("messageCoordinateUnits".to_string(), json!("physical_pixels")),
            ("messageCoordinateRange".to_string(), json!({
                "min": i16::MIN, "max": i16::MAX,
            })),
        ]);
        return Err(err);
    };
    Ok(pack_lparam_xy(i32::from(message_x), i32::from(message_y)))
}

#[cfg(any(windows, test))]
pub(crate) fn checked_wheel_deltas(dx: i32, dy: i32) -> Result<(i16, i16), crate::providers::ProviderError> {
    match (i16::try_from(dx), i16::try_from(dy)) {
        (Ok(x), Ok(y)) => Ok((x, y)),
        _ => {
            let mut err = message_range_error(
                "Win32 wheel deltaX and deltaY must each be between -32768 and 32767.",
                "message_wheel_delta_out_of_range",
            );
            err.payload.insert("deltaX".into(), json!(dx));
            err.payload.insert("deltaY".into(), json!(dy));
            Err(err)
        }
    }
}

#[cfg(any(windows, test))]
fn message_range_error(message: &str, reason: &str) -> crate::providers::ProviderError {
    let payload = crate::types::JsonObject::from_iter([
        ("ok".to_string(), json!(false)),
        ("code".to_string(), json!("validation_failed")),
        ("message".to_string(), json!(message)),
        ("route".to_string(), json!("win32-bg-message")),
        ("degradedReason".to_string(), json!(reason)),
        ("dispatched".to_string(), json!(false)),
        ("dispatchStage".to_string(), json!("before_dispatch")),
        ("dispatchPrimitiveAttempts".to_string(), json!(0)),
        ("dispatchPrimitiveAcknowledgements".to_string(), json!(0)),
        ("partialDispatchPossible".to_string(), json!(false)),
        ("failedPrimitivePostAttempted".to_string(), json!(false)),
        ("cleanupAttempted".to_string(), json!(false)),
        ("cleanupPrimitiveAttempts".to_string(), json!(0)),
        ("cleanupPrimitiveAcknowledgements".to_string(), json!(0)),
        ("cleanupDispatchAcknowledged".to_string(), serde_json::Value::Null),
        ("pendingReleaseCount".to_string(), json!(0)),
        ("inputStateVerified".to_string(), json!(false)),
        ("verified".to_string(), json!(false)),
        ("fallbackAttempted".to_string(), json!(false)),
        ("intrusiveFallbackRequired".to_string(), json!(false)),
    ]);
    crate::providers::ProviderError::new("validation_failed", message, payload)
}

/// Pack wheel delta and modifier key flags into Win32 `WPARAM` (`MAKEWPARAM(key_state, delta)`).
pub fn pack_wheel_wparam(delta: i16, key_state: u16) -> usize {
    let lo = key_state as usize;
    let hi = ((delta as u16) as usize) << 16;
    lo | hi
}

/// Build the Win32 `WM_KEYDOWN` / `WM_KEYUP` / `WM_SYSKEYDOWN` / `WM_SYSKEYUP` `lParam`.
///
/// Bit layout:
/// - bits 0..15: repeat count
/// - bits 16..23: OEM scan code
/// - bit 24: extended key flag
/// - bit 29: context code (1 when Alt is down / system key)
/// - bit 30: previous key state (1 for key-up)
/// - bit 31: transition state (0 for key-down, 1 for key-up)
pub fn build_key_lparam(
    scan_code: u8,
    extended: bool,
    is_up: bool,
    repeat_count: u16,
    alt_down: bool,
) -> isize {
    let mut value: u32 = u32::from(repeat_count.max(1));
    value |= u32::from(scan_code) << 16;
    if extended {
        value |= 1 << 24;
    }
    if alt_down {
        value |= 1 << 29;
    }
    if is_up {
        value |= 1 << 30;
        value |= 1 << 31;
    }
    value as isize
}

/// Interpolate `steps` intermediate points from `(from_x, from_y)` to `(to_x, to_y)`,
/// always ending at `(to_x, to_y)`.
pub fn interpolate_drag_points(
    from_x: i32,
    from_y: i32,
    to_x: i32,
    to_y: i32,
    steps: usize,
) -> Vec<(i32, i32)> {
    let count = steps.clamp(1, 200);
    let mut out = Vec::with_capacity(count);
    for i in 1..=count {
        let t = i as f64 / count as f64;
        let x = (f64::from(from_x) + (f64::from(to_x) - f64::from(from_x)) * t).round() as i32;
        let y = (f64::from(from_y) + (f64::from(to_y) - f64::from(from_y)) * t).round() as i32;
        out.push((x, y));
    }
    out
}

/// Virtual key specification `(vk_code, is_extended, optional_printable_char)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtualKeySpec {
    pub vk: u16,
    pub extended: bool,
    pub is_modifier: bool,
    pub is_alt: bool,
}

/// Parse a key name (e.g., `"Enter"`, `"Ctrl"`, `"A"`, `"F5"`, `"ArrowDown"`) into a Windows
/// virtual-key specification.
pub fn parse_virtual_key(raw: &str) -> Option<VirtualKeySpec> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let spec = match lower.as_str() {
        "enter" | "return" => (0x0D, false, false, false),
        "escape" | "esc" => (0x1B, false, false, false),
        "tab" => (0x09, false, false, false),
        "backspace" | "bksp" => (0x08, false, false, false),
        "space" | "spacebar" => (0x20, false, false, false),
        "delete" | "del" => (0x2E, true, false, false),
        "insert" | "ins" => (0x2D, true, false, false),
        "home" => (0x24, true, false, false),
        "end" => (0x23, true, false, false),
        "pageup" | "page-up" | "pgup" => (0x21, true, false, false),
        "pagedown" | "page-down" | "pgdn" => (0x22, true, false, false),
        "arrowup" | "up" => (0x26, true, false, false),
        "arrowdown" | "down" => (0x28, true, false, false),
        "arrowleft" | "left" => (0x25, true, false, false),
        "arrowright" | "right" => (0x27, true, false, false),
        "ctrl" | "control" | "lctrl" => (0x11, false, true, false),
        "rctrl" => (0xA3, true, true, false),
        "shift" | "lshift" => (0x10, false, true, false),
        "rshift" => (0xA1, false, true, false),
        "alt" | "menu" | "lalt" => (0x12, false, true, true),
        "ralt" => (0xA5, true, true, true),
        "win" | "meta" | "super" | "lwin" => (0x5B, true, true, false),
        "rwin" => (0x5C, true, true, false),
        "capslock" => (0x14, false, false, false),
        "printscreen" | "prtsc" => (0x2C, true, false, false),
        "pause" => (0x13, false, false, false),
        _ => {
            // Function keys F1..F24
            if let Some(rest) = lower.strip_prefix('f')
                && let Ok(num) = rest.parse::<u16>()
                && (1..=24).contains(&num)
            {
                return Some(VirtualKeySpec {
                    vk: 0x70 + (num - 1),
                    extended: false,
                    is_modifier: false,
                    is_alt: false,
                });
            }
            // Single ASCII alphanumeric or common punctuation
            let mut chars = trimmed.chars();
            if let (Some(ch), None) = (chars.next(), chars.next()) {
                let vk = match ch {
                    'a'..='z' => ch.to_ascii_uppercase() as u16,
                    'A'..='Z' | '0'..='9' => ch as u16,
                    '-' => 0xBD,
                    '=' => 0xBB,
                    '[' => 0xDB,
                    ']' => 0xDD,
                    '\\' => 0xDC,
                    ';' => 0xBA,
                    '\'' => 0xDE,
                    ',' => 0xBC,
                    '.' => 0xBE,
                    '/' => 0xBF,
                    '`' => 0xC0,
                    _ => return None,
                };
                return Some(VirtualKeySpec {
                    vk,
                    extended: false,
                    is_modifier: false,
                    is_alt: false,
                });
            }
            return None;
        }
    };
    Some(VirtualKeySpec {
        vk: spec.0,
        extended: spec.1,
        is_modifier: spec.2,
        is_alt: spec.3,
    })
}

/// Parse a hotkey combo string like `"Ctrl+Shift+S"` or `"Ctrl+A"` into individual key tokens.
/// Retain every trimmed segment, including empty ones, for validation before focus or wake.
pub fn parse_hotkey_combo(combo: &str) -> Vec<String> {
    combo
        .split('+')
        .map(|part| part.trim().to_string())
        .collect()
}

/// Helper to attach standard background observability fields to a JSON payload.
pub fn attach_bg_observability(
    obj: &mut crate::types::JsonObject,
    route: &str,
    background_safe: bool,
    degraded_reason: Option<&str>,
    intrusive_fallback_required: bool,
) {
    obj.insert("route".to_string(), json!(route));
    obj.insert("backgroundSafe".to_string(), json!(background_safe));
    obj.insert(
        "intrusiveFallbackRequired".to_string(),
        json!(intrusive_fallback_required),
    );
    if let Some(reason) = degraded_reason {
        obj.insert("degradedReason".to_string(), json!(reason));
    }
}

#[cfg(windows)]
mod imp {
    use std::thread;
    use std::time::Duration;

    use serde_json::json;
    use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_INVALID_WINDOW_HANDLE, HWND, LPARAM, POINT, WPARAM};
    use windows::Win32::Graphics::Gdi::ScreenToClient;
    use windows::Win32::UI::Input::KeyboardAndMouse::{MAPVK_VK_TO_VSC, MapVirtualKeyW};
    use windows::Win32::UI::WindowsAndMessaging::{
        CWP_SKIPDISABLED, CWP_SKIPINVISIBLE, CWP_SKIPTRANSPARENT, ChildWindowFromPointEx,
        IsWindow, IsWindowUnicode, PostMessageW, RealChildWindowFromPoint, WM_CHAR,
        WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDBLCLK,
        WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL,
        WM_RBUTTONDBLCLK, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_UNICHAR,
    };

    use super::{
        CoordSpace, MouseButton, build_key_lparam, checked_message_lparam,
        interpolate_drag_points, pack_lparam_xy, pack_wheel_wparam, parse_virtual_key,
    };
    use crate::providers::ProviderError;
    use crate::providers::action_evidence::{DispatchProgress, observe_action};
    use crate::providers::dpi;
    use crate::providers::window::{TargetIdentity, VisualTarget, find_window_by_hash, hash_handle_from_hwnd};
    use crate::types::JsonObject;

    const MK_LBUTTON: usize = 0x0001;
    const MK_RBUTTON: usize = 0x0002;
    const MK_MBUTTON: usize = 0x0010;
    const WM_MOUSEHOVER: u32 = 0x02A1;
    const MAX_LONG_PRESS_MS: u64 = 10_000;
    const MAX_DRAG_DURATION_MS: u64 = 10_000;
    const MAX_HIT_TEST_DEPTH: usize = 16;

    fn button_messages(button: MouseButton) -> (u32, u32, u32, usize) {
        match button {
            MouseButton::Left => (WM_LBUTTONDOWN, WM_LBUTTONUP, WM_LBUTTONDBLCLK, MK_LBUTTON),
            MouseButton::Right => (WM_RBUTTONDOWN, WM_RBUTTONUP, WM_RBUTTONDBLCLK, MK_RBUTTON),
            MouseButton::Middle => (WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MBUTTONDBLCLK, MK_MBUTTON),
        }
    }

    fn post_msg(hwnd: HWND, msg: u32, wparam: usize, lparam: isize) -> Result<(), ProviderError> {
        unsafe { PostMessageW(Some(hwnd), msg, WPARAM(wparam), LPARAM(lparam)) }.map_err(|e| {
            let code = post_error_code(e.code());
            let mut payload = JsonObject::new();
            payload.insert("ok".to_string(), json!(false));
            payload.insert("provider".to_string(), json!("windows-rust"));
            payload.insert("mode".to_string(), json!("rust-win32-bg"));
            payload.insert("code".to_string(), json!(code));
            payload.insert("dispatched".to_string(), json!(false));
            payload.insert("partialDispatchPossible".to_string(), json!(false));
            payload.insert("failedPrimitivePostAttempted".to_string(), json!(true));
            payload.insert("win32Message".to_string(), json!(message_name(msg)));
            payload.insert("win32Error".to_string(), json!(format!("{:?}", e.code())));
            payload.insert("degradedReason".to_string(), json!("window_message_rejected"));
            payload.insert(
                "message".to_string(),
                json!(format!("PostMessageW(0x{msg:04x}) rejected: {e}")),
            );
            ProviderError::new(
                code,
                format!("PostMessageW(0x{msg:04x}) rejected: {e}"),
                payload,
            )
        })
    }

    fn post_error_code(error: windows::core::HRESULT) -> &'static str {
        if error == windows::core::HRESULT::from_win32(ERROR_ACCESS_DENIED.0) {
            "permission_boundary"
        } else if error == windows::core::HRESULT::from_win32(ERROR_INVALID_WINDOW_HANDLE.0) {
            "target_not_found"
        } else {
            "provider_action_failed"
        }
    }

    fn message_name(message: u32) -> &'static str {
        match message {
            WM_MOUSEMOVE => "PostMessageW.WM_MOUSEMOVE",
            WM_MOUSEHOVER => "PostMessageW.WM_MOUSEHOVER",
            WM_LBUTTONDOWN => "PostMessageW.WM_LBUTTONDOWN",
            WM_LBUTTONUP => "PostMessageW.WM_LBUTTONUP",
            WM_LBUTTONDBLCLK => "PostMessageW.WM_LBUTTONDBLCLK",
            WM_RBUTTONDOWN => "PostMessageW.WM_RBUTTONDOWN",
            WM_RBUTTONUP => "PostMessageW.WM_RBUTTONUP",
            WM_RBUTTONDBLCLK => "PostMessageW.WM_RBUTTONDBLCLK",
            WM_MBUTTONDOWN => "PostMessageW.WM_MBUTTONDOWN",
            WM_MBUTTONUP => "PostMessageW.WM_MBUTTONUP",
            WM_MBUTTONDBLCLK => "PostMessageW.WM_MBUTTONDBLCLK",
            WM_MOUSEWHEEL => "PostMessageW.WM_MOUSEWHEEL",
            WM_MOUSEHWHEEL => "PostMessageW.WM_MOUSEHWHEEL",
            WM_KEYDOWN => "PostMessageW.WM_KEYDOWN",
            WM_KEYUP => "PostMessageW.WM_KEYUP",
            WM_SYSKEYDOWN => "PostMessageW.WM_SYSKEYDOWN",
            WM_SYSKEYUP => "PostMessageW.WM_SYSKEYUP",
            WM_CHAR => "PostMessageW.WM_CHAR",
            WM_UNICHAR => "PostMessageW.WM_UNICHAR",
            _ => "PostMessageW",
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct QueuedMessage {
        kind: u32,
        wparam: usize,
        lparam: isize,
    }

    impl QueuedMessage {
        fn release(self) -> Option<Self> {
            let kind = match self.kind {
                WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => WM_LBUTTONUP,
                WM_RBUTTONDOWN | WM_RBUTTONDBLCLK => WM_RBUTTONUP,
                WM_MBUTTONDOWN | WM_MBUTTONDBLCLK => WM_MBUTTONUP,
                WM_KEYDOWN => WM_KEYUP,
                WM_SYSKEYDOWN => WM_SYSKEYUP,
                _ => return None,
            };
            let keyboard = matches!(kind, WM_KEYUP | WM_SYSKEYUP);
            let lparam = if keyboard {
                let mut flags = (self.lparam as u32 & 0x21ff_0000) | 0xc000_0001;
                if kind == WM_KEYUP {
                    flags &= !(1 << 29);
                }
                flags as isize
            } else {
                self.lparam
            };
            Some(Self { kind, wparam: if keyboard { self.wparam } else { 0 }, lparam })
        }

        fn same_release(self, other: Self) -> bool {
            self.kind == other.kind
                && (!matches!(self.kind, WM_KEYUP | WM_SYSKEYUP) || self.wparam == other.wparam)
        }
    }

    #[derive(Default)]
    struct ReleaseReport {
        attempts: usize,
        acknowledgements: usize,
        pending: usize,
        errors: Vec<JsonObject>,
        dpi_context_restored: Option<bool>,
        message_sequence_completed: Option<bool>,
    }

    impl ReleaseReport {
        fn attach(&self, payload: &mut JsonObject) {
            payload.insert("cleanupAttempted".to_string(), json!(self.attempts > 0));
            payload.insert("cleanupPrimitiveAttempts".to_string(), json!(self.attempts));
            payload.insert("cleanupPrimitiveAcknowledgements".to_string(), json!(self.acknowledgements));
            payload.insert("cleanupDispatchAcknowledged".to_string(), json!(
                (self.attempts > 0).then_some(self.attempts == self.acknowledgements)
            ));
            payload.insert("pendingReleaseCount".to_string(), json!(self.pending));
            payload.insert("inputStateVerified".to_string(), json!(false));
            if let Some(restored) = self.dpi_context_restored {
                payload.insert("messageDpiAwareness".to_string(), json!("per_monitor_v2"));
                payload.insert("dpiContextRestored".to_string(), json!(restored));
            }
            if let Some(completed) = self.message_sequence_completed {
                payload.insert("messageSequenceCompleted".to_string(), json!(completed));
            }
            if !self.errors.is_empty() {
                payload.insert("cleanupErrors".to_string(), json!(self.errors));
            }
        }
    }

    type MessageSender<'a> = dyn FnMut(QueuedMessage, bool) -> Result<(), ProviderError> + 'a;

    struct MessageSequence<'borrow, 'sender> {
        progress: &'borrow mut DispatchProgress,
        sender: &'borrow mut MessageSender<'sender>,
        pending: Vec<QueuedMessage>,
    }

    impl MessageSequence<'_, '_> {
        fn post(&mut self, kind: u32, wparam: usize, lparam: isize) -> Result<(), ProviderError> {
            let message = QueuedMessage { kind, wparam, lparam };
            self.progress.call(message_name(kind), false, || (self.sender)(message, false))?;
            if let Some(release) = message.release() {
                if let Some(existing) = self.pending.iter_mut().find(|pending| pending.same_release(release)) {
                    *existing = release;
                } else {
                    self.pending.push(release);
                }
            } else if matches!(kind, WM_KEYUP | WM_SYSKEYUP | WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP) {
                self.pending.retain(|pending| !pending.same_release(message));
            } else if kind == WM_MOUSEMOVE {
                for pending in &mut self.pending {
                    if matches!(pending.kind, WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP) {
                        pending.lparam = lparam;
                    }
                }
            }
            Ok(())
        }

        fn release_pending(&mut self) -> ReleaseReport {
            let mut report = ReleaseReport::default();
            // Drain before sending so a failed cleanup cannot be retried by Drop.
            for message in std::mem::take(&mut self.pending).into_iter().rev() {
                report.attempts += 1;
                match (self.sender)(message, true) {
                    Ok(()) => report.acknowledgements += 1,
                    Err(err) => {
                        report.pending += 1;
                        let mut failure = JsonObject::new();
                        failure.insert("primitive".to_string(), json!(message_name(message.kind)));
                        failure.insert("code".to_string(), json!(err.code));
                        failure.insert("message".to_string(), json!(err.message));
                        for key in [
                            "win32Error", "degradedReason", "failedPrimitivePostAttempted",
                            "targetIdentityMatched", "targetIdentityCheckPhase", "targetIdentityScope",
                        ] {
                            if let Some(value) = err.payload.get(key) {
                                failure.insert(key.to_string(), value.clone());
                            }
                        }
                        report.errors.push(failure);
                    }
                }
            }
            report
        }
    }

    impl Drop for MessageSequence<'_, '_> {
        fn drop(&mut self) {
            // Returned errors collect cleanup evidence below; unwinding still releases
            // acknowledged downs without using system input or activating a window.
            let _ = self.release_pending();
        }
    }

    fn run_message_sequence<'sender>(
        progress: &mut DispatchProgress,
        sender: &mut MessageSender<'sender>,
        operation: impl FnOnce(&mut MessageSequence<'_, 'sender>) -> Result<(), ProviderError>,
    ) -> Result<ReleaseReport, ProviderError> {
        let mut sequence = MessageSequence { progress, sender, pending: Vec::new() };
        let mut result = operation(&mut sequence);
        if result.is_ok() && !sequence.pending.is_empty() {
            result = Err(ProviderError::new(
                "provider_action_failed",
                "Background message sequence ended without acknowledging all release messages.",
                JsonObject::new(),
            ));
        }
        let report = if result.is_err() { sequence.release_pending() } else { ReleaseReport::default() };
        match result {
            Ok(()) => Ok(report),
            Err(mut err) => {
                report.attach(&mut err.payload);
                Err(err)
            }
        }
    }

    fn finish_message_dpi_scope(
        scoped: Option<(Result<ReleaseReport, ProviderError>, bool)>,
        progress: &mut DispatchProgress,
    ) -> Result<ReleaseReport, ProviderError> {
        let Some((result, restored)) = scoped else {
            let mut error = ProviderError::unavailable(
                "Background messages require an established PMv2 sender context.",
            );
            error.payload.insert("degradedReason".to_string(), json!("message_dpi_context_unavailable"));
            error.payload.insert("messageDpiAwareness".to_string(), serde_json::Value::Null);
            error.payload.insert("dpiContextRestored".to_string(), serde_json::Value::Null);
            error.payload.insert("messageSequenceCompleted".to_string(), json!(false));
            error.payload.insert("failedPrimitivePostAttempted".to_string(), json!(false));
            return Err(error);
        };
        match result {
            Ok(mut report) => {
                // Typed progress, not output metadata, owns this acknowledgement.
                progress.mark_message_sequence_completed();
                report.dpi_context_restored = Some(restored);
                report.message_sequence_completed = Some(true);
                if restored {
                    Ok(report)
                } else {
                    let mut error = ProviderError::unavailable(
                        "Background messages were acknowledged, but the sender's host DPI context was not restored.",
                    );
                    error.payload.insert("degradedReason".to_string(), json!("message_dpi_context_restore_failed"));
                    report.attach(&mut error.payload);
                    Err(error)
                }
            }
            Err(mut error) => {
                error.payload.insert("messageDpiAwareness".to_string(), json!("per_monitor_v2"));
                error.payload.insert("dpiContextRestored".to_string(), json!(restored));
                error.payload.insert("messageSequenceCompleted".to_string(), json!(false));
                if !restored {
                    error.payload.insert("dpiContextError".to_string(), json!({
                        "code": "message_dpi_context_restore_failed",
                        "message": "The original message error is retained; sender host-context restoration also failed.",
                    }));
                }
                Err(error)
            }
        }
    }

    fn identity_failure(phase: &str, message: Option<QueuedMessage>) -> ProviderError {
        let mut payload = JsonObject::new();
        payload.insert("dispatched".to_string(), json!(false));
        payload.insert("partialDispatchPossible".to_string(), json!(false));
        payload.insert("failedPrimitivePostAttempted".to_string(), json!(false));
        payload.insert("targetIdentityMatched".to_string(), json!(false));
        payload.insert("targetIdentityCheckPhase".to_string(), json!(phase));
        payload.insert("targetIdentityScope".to_string(), json!("thread_process"));
        payload.insert("degradedReason".to_string(), json!(if phase == "prepare" {
            "message_target_identity_unavailable"
        } else {
            "message_target_identity_changed"
        }));
        if let Some(message) = message {
            payload.insert("win32Message".to_string(), json!(message_name(message.kind)));
        }
        ProviderError::new(
            "target_not_found",
            "Window message blocked because the target thread/process is unavailable or changed.",
            payload,
        )
    }

    fn post_with_identity(
        expected: TargetIdentity,
        observed: Option<TargetIdentity>,
        message: QueuedMessage,
        cleanup: bool,
        post: impl FnOnce() -> Result<(), ProviderError>,
    ) -> Result<(), ProviderError> {
        let phase = if cleanup { "cleanup" } else { "dispatch" };
        if observed != Some(expected) {
            return Err(identity_failure(phase, Some(message)));
        }
        post().map_err(|mut err| {
            err.payload.insert("targetIdentityMatched".to_string(), json!(true));
            err.payload.insert("targetIdentityCheckPhase".to_string(), json!(phase));
            err.payload.insert("targetIdentityScope".to_string(), json!("thread_process"));
            err
        })
    }

    fn check_background_identity(
        expected: Option<TargetIdentity>, observed: Option<TargetIdentity>, phase: &str,
    ) -> Result<TargetIdentity, ProviderError> {
        match observed {
            Some(identity) if expected.is_none_or(|expected| expected == identity) => Ok(identity),
            _ => {
                let mut error = identity_failure(phase, None);
                error.payload.insert("targetIdentityScope".into(), json!("top_level_thread_process"));
                error.payload.insert("degradedReason".into(), json!(if observed.is_none() {
                    "message_target_identity_unavailable"
                } else {
                    "message_target_identity_changed"
                }));
                Err(error)
            }
        }
    }

    fn post_with_background_identity(
        top: Option<(TargetIdentity, Option<TargetIdentity>)>, expected: TargetIdentity,
        observed: Option<TargetIdentity>, message: QueuedMessage, cleanup: bool,
        post: impl FnOnce() -> Result<(), ProviderError>,
    ) -> Result<(), ProviderError> {
        if let Some((expected, observed)) = top {
            check_background_identity(Some(expected), observed, if cleanup { "cleanup_top" } else { "dispatch_top" })
                .map_err(|mut error| {
                    error.payload.insert("win32Message".into(), json!(message_name(message.kind)));
                    error
                })?;
        }
        post_with_identity(expected, observed, message, cleanup, post)
    }

    /// Borrows a receiver and samples its thread/process before each original or cleanup post.
    /// This is not an atomic check-and-post or a proof of HWND generation.
    pub(crate) struct WindowMessageTarget {
        target: HWND,
        identity: TargetIdentity,
        top: Option<VisualTarget>,
    }

    impl WindowMessageTarget {
        pub(crate) fn new(target: HWND) -> Result<Self, ProviderError> {
            let identity = TargetIdentity::capture(target)
                .ok_or_else(|| identity_failure("prepare", None))?;
            Ok(Self { target, identity, top: None })
        }

        fn for_background(target: HWND, top: VisualTarget) -> Result<Self, ProviderError> {
            check_background_identity(Some(top.1), TargetIdentity::capture(top.0), "prepare_top")?;
            let mut receiver = Self::new(target)?;
            receiver.top = Some(top);
            Ok(receiver)
        }

        fn sequence(
            &self,
            progress: &mut DispatchProgress,
            operation: impl FnOnce(&mut MessageSequence<'_, '_>) -> Result<(), ProviderError>,
        ) -> Result<ReleaseReport, ProviderError> {
            let mut sender = |message: QueuedMessage, cleanup: bool| {
                post_with_background_identity(
                    self.top.map(|(hwnd, expected)| (expected, TargetIdentity::capture(hwnd))),
                    self.identity, TargetIdentity::capture(self.target), message, cleanup,
                    || post_msg(self.target, message.kind, message.wparam, message.lparam),
                )
            };
            // PostMessage applies DPI translation from the sender to the receiver.
            // Encode physical pixels and send in PMv2; do not pre-scale into target units.
            // Keep original/cleanup results if restoring the host context fails.
            let scoped = dpi::with_per_monitor_v2_observed(|| {
                run_message_sequence(progress, &mut sender, operation)
            });
            let mut result = finish_message_dpi_scope(scoped, progress);
            if let Err(err) = &mut result {
                err.payload.insert(
                    "resolvedChildHash".to_string(), json!(hash_handle_from_hwnd(self.target)),
                );
            }
            result
        }

        pub(crate) fn post_messages(
            &self,
            progress: &mut DispatchProgress,
            messages: &[(u32, usize, isize)],
        ) -> Result<JsonObject, ProviderError> {
            let releases = self.sequence(progress, |sequence| {
                for &(kind, wparam, lparam) in messages {
                    sequence.post(kind, wparam, lparam)?;
                }
                Ok(())
            })?;
            let mut payload = JsonObject::new();
            releases.attach(&mut payload);
            payload.insert("targetIdentityScope".to_string(), json!("thread_process"));
            Ok(payload)
        }
    }

    pub(crate) fn attach_message_cleanup_defaults(payload: &mut JsonObject) {
        if !payload.contains_key("cleanupAttempted") {
            ReleaseReport::default().attach(payload);
        }
    }

    struct BackgroundContext<'a> {
        top: HWND,
        top_identity: TargetIdentity,
        hash: &'a str,
        progress: &'a mut DispatchProgress,
    }

    impl BackgroundContext<'_> {
        fn sequence(
            &mut self,
            target: HWND,
            operation: impl FnOnce(&mut MessageSequence<'_, '_>) -> Result<(), ProviderError>,
        ) -> Result<ReleaseReport, ProviderError> {
            WindowMessageTarget::for_background(target, (self.top, self.top_identity))?
                .sequence(self.progress, operation)
        }
    }

    enum BackgroundWindow {
        Lookup,
        Handle(HWND),
        Bound(VisualTarget),
    }

    fn observe_background(
        hash: &str,
        top: BackgroundWindow,
        action: &str,
        operation: impl FnOnce(&mut BackgroundContext<'_>) -> Result<JsonObject, ProviderError>,
    ) -> Result<JsonObject, ProviderError> {
        let mut target = JsonObject::new();
        target.insert("windowHandleHash".to_string(), json!(hash));
        let mut result = observe_action(
            &target, "win32-bg-message", "postmessage_queue_ack_only", |progress| {
                let (top, expected) = match top {
                    BackgroundWindow::Lookup => (resolve_top_window(hash)?, None),
                    BackgroundWindow::Handle(top) => (top, None),
                    BackgroundWindow::Bound((top, expected)) => (top, Some(expected)),
                };
                if expected.is_none() && !unsafe { IsWindow(Some(top)) }.as_bool() {
                    return Err(ProviderError::new(
                        "target_not_found",
                        "Background input requires a current target window.",
                        JsonObject::new(),
                    ));
                }
                let top_identity = check_background_identity(expected, TargetIdentity::capture(top), "prepare_top")?;
                operation(&mut BackgroundContext { top, top_identity, hash, progress })
            },
        );
        let payload = match &mut result { Ok(payload) => payload, Err(err) => &mut err.payload };
        payload.insert("action".to_string(), json!(action));
        payload.insert("windowHandleHash".to_string(), json!(hash));
        payload.insert("messageCoordinateUnits".to_string(), json!("physical_pixels"));
        attach_message_cleanup_defaults(payload);
        result
    }

    fn screen_point(top: HWND, x: i32, y: i32, coord_space: CoordSpace) -> Result<POINT, ProviderError> {
        if coord_space == CoordSpace::Client {
            let (x, y) = dpi::client_to_screen_point(top, x, y).ok_or_else(|| {
                ProviderError::unavailable("Physical ClientToScreen query failed for target window")
            })?;
            Ok(POINT { x, y })
        } else {
            Ok(POINT { x, y })
        }
    }

    /// Resolve the deepest child control `HWND` under `(screen_x, screen_y)` inside `top_hwnd`,
    /// returning `(target_hwnd, client_x, client_y, screen_x, screen_y)`.
    pub fn resolve_child_target(
        top_hwnd: HWND,
        x: i32,
        y: i32,
        coord_space: CoordSpace,
    ) -> Result<(HWND, i32, i32, i32, i32), ProviderError> {
        dpi::with_per_monitor_v2(|| {
            let point = screen_point(top_hwnd, x, y, coord_space)?;
            let (screen_x, screen_y) = (point.x, point.y);

            let mut current = top_hwnd;
            let mut depth = 0;
            loop {
                let mut pt = POINT {
                    x: screen_x,
                    y: screen_y,
                };
                if !unsafe { ScreenToClient(current, &mut pt) }.as_bool() {
                    return Err(ProviderError::unavailable(
                        "ScreenToClient failed for resolved target window",
                    ));
                }
                let child = unsafe {
                    let real = RealChildWindowFromPoint(current, pt);
                    if !real.0.is_null() && real != current {
                        real
                    } else {
                        ChildWindowFromPointEx(
                            current,
                            pt,
                            CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT,
                        )
                    }
                };
                if child.0.is_null() || child == current {
                    return Ok((current, pt.x, pt.y, screen_x, screen_y));
                }
                if depth == MAX_HIT_TEST_DEPTH {
                    let mut error = ProviderError::unavailable(
                        "Background child hit-testing exceeded its bounded traversal depth.",
                    );
                    error.payload.insert("degradedReason".to_string(), json!("child_hit_test_depth_exceeded"));
                    error.payload.insert("childHitTestDepth".to_string(), json!(depth));
                    error.payload.insert("childHitTestDepthLimit".to_string(), json!(MAX_HIT_TEST_DEPTH));
                    error.payload.insert("childHitTestTruncated".to_string(), json!(true));
                    return Err(error);
                }
                current = child;
                depth += 1;
            }
        }).ok_or_else(|| {
            ProviderError::unavailable("Physical child hit-test DPI context could not be established or restored")
        })?
    }

    fn resolve_top_window(window_handle_hash: &str) -> Result<HWND, ProviderError> {
        find_window_by_hash(window_handle_hash).ok_or_else(|| {
            let mut payload = JsonObject::new();
            payload.insert("ok".to_string(), json!(false));
            payload.insert("provider".to_string(), json!("windows-rust"));
            payload.insert("mode".to_string(), json!("rust-win32-bg"));
            payload.insert("code".to_string(), json!("target_not_found"));
            payload.insert(
                "message".to_string(),
                json!("windowHandleHash did not match a current top-level window."),
            );
            ProviderError::new(
                "target_not_found",
                "windowHandleHash did not match a current top-level window.",
                payload,
            )
        })
    }

    fn build_bg_result(
        window_handle_hash: &str,
        target_hwnd: HWND,
        releases: ReleaseReport,
    ) -> JsonObject {
        let mut out = JsonObject::new();
        out.insert("ok".to_string(), json!(true));
        out.insert("provider".to_string(), json!("windows-rust"));
        out.insert("mode".to_string(), json!("rust-win32-bg"));
        out.insert("windowHandleHash".to_string(), json!(window_handle_hash));
        out.insert(
            "resolvedChildHash".to_string(),
            json!(hash_handle_from_hwnd(target_hwnd)),
        );
        out.insert("keyboardInput".to_string(), json!(false));
        out.insert("targetIdentityScope".to_string(), json!("thread_process"));
        releases.attach(&mut out);
        out
    }

    /// Background click (left, right, or middle) at `(x, y)` without moving the physical cursor.
    pub fn bg_click(
        window_handle_hash: &str,
        x: i32,
        y: i32,
        coord_space: CoordSpace,
        button: MouseButton,
    ) -> Result<JsonObject, ProviderError> {
        observe_background(window_handle_hash, BackgroundWindow::Lookup, "click", |ctx| {
            click_dispatch(ctx, x, y, coord_space, button)
        })
    }

    pub fn bg_click_hwnd(
        top: HWND,
        window_handle_hash: &str,
        x: i32,
        y: i32,
        coord_space: CoordSpace,
        button: MouseButton,
    ) -> Result<JsonObject, ProviderError> {
        observe_background(window_handle_hash, BackgroundWindow::Handle(top), "click", |ctx| {
            click_dispatch(ctx, x, y, coord_space, button)
        })
    }

    pub(crate) fn bg_click_bound(
        top: VisualTarget,
        window_handle_hash: &str,
        x: i32,
        y: i32,
        coord_space: CoordSpace,
        button: MouseButton,
    ) -> Result<JsonObject, ProviderError> {
        observe_background(window_handle_hash, BackgroundWindow::Bound(top), "click", |ctx| {
            click_dispatch(ctx, x, y, coord_space, button)
        })
    }

    fn click_dispatch(
        ctx: &mut BackgroundContext<'_>,
        x: i32,
        y: i32,
        coord_space: CoordSpace,
        button: MouseButton,
    ) -> Result<JsonObject, ProviderError> {
        let (target, cx, cy, sx, sy) = resolve_child_target(ctx.top, x, y, coord_space)?;
        let lparam = checked_message_lparam(cx, cy, CoordSpace::Client)?;
        let (down_msg, up_msg, _dbl_msg, mk_flag) = button_messages(button);

        let releases = ctx.sequence(target, |sequence| {
            sequence.post(WM_MOUSEMOVE, 0, lparam)?;
            sequence.post(down_msg, mk_flag, lparam)?;
            sequence.post(up_msg, 0, lparam)
        })?;

        let mut out = build_bg_result(ctx.hash, target, releases);
        out.insert("button".to_string(), json!(button.as_str()));
        out.insert("clientPoint".to_string(), json!({ "x": cx, "y": cy }));
        out.insert("screenPoint".to_string(), json!({ "x": sx, "y": sy }));
        Ok(out)
    }

    /// Background double-click at `(x, y)`.
    pub fn bg_double_click(
        window_handle_hash: &str,
        x: i32,
        y: i32,
        coord_space: CoordSpace,
        button: MouseButton,
    ) -> Result<JsonObject, ProviderError> {
        observe_background(window_handle_hash, BackgroundWindow::Lookup, "doubleClick", |ctx| {
            double_click_dispatch(ctx, x, y, coord_space, button)
        })
    }

    pub fn bg_double_click_hwnd(
        top: HWND,
        window_handle_hash: &str,
        x: i32,
        y: i32,
        coord_space: CoordSpace,
        button: MouseButton,
    ) -> Result<JsonObject, ProviderError> {
        observe_background(window_handle_hash, BackgroundWindow::Handle(top), "doubleClick", |ctx| {
            double_click_dispatch(ctx, x, y, coord_space, button)
        })
    }

    pub(crate) fn bg_double_click_bound(
        top: VisualTarget,
        window_handle_hash: &str,
        x: i32,
        y: i32,
        coord_space: CoordSpace,
        button: MouseButton,
    ) -> Result<JsonObject, ProviderError> {
        observe_background(window_handle_hash, BackgroundWindow::Bound(top), "doubleClick", |ctx| {
            double_click_dispatch(ctx, x, y, coord_space, button)
        })
    }

    fn double_click_dispatch(
        ctx: &mut BackgroundContext<'_>,
        x: i32,
        y: i32,
        coord_space: CoordSpace,
        button: MouseButton,
    ) -> Result<JsonObject, ProviderError> {
        let (target, cx, cy, sx, sy) = resolve_child_target(ctx.top, x, y, coord_space)?;
        let lparam = checked_message_lparam(cx, cy, CoordSpace::Client)?;
        let (down_msg, up_msg, dbl_msg, mk_flag) = button_messages(button);

        let releases = ctx.sequence(target, |sequence| {
            sequence.post(WM_MOUSEMOVE, 0, lparam)?;
            sequence.post(down_msg, mk_flag, lparam)?;
            sequence.post(up_msg, 0, lparam)?;
            sequence.post(dbl_msg, mk_flag, lparam)?;
            sequence.post(up_msg, 0, lparam)
        })?;

        let mut out = build_bg_result(ctx.hash, target, releases);
        out.insert("button".to_string(), json!(button.as_str()));
        out.insert("clientPoint".to_string(), json!({ "x": cx, "y": cy }));
        out.insert("screenPoint".to_string(), json!({ "x": sx, "y": sy }));
        Ok(out)
    }

    /// Background long-press at `(x, y)` holding the button for `duration_ms`.
    pub fn bg_long_press(
        window_handle_hash: &str,
        x: i32,
        y: i32,
        coord_space: CoordSpace,
        button: MouseButton,
        duration_ms: u64,
    ) -> Result<JsonObject, ProviderError> {
        observe_background(window_handle_hash, BackgroundWindow::Lookup, "longPress", |ctx| {
            long_press_dispatch(ctx, x, y, coord_space, button, duration_ms)
        })
    }

    pub fn bg_long_press_hwnd(
        top: HWND,
        window_handle_hash: &str,
        x: i32,
        y: i32,
        coord_space: CoordSpace,
        button: MouseButton,
        duration_ms: u64,
    ) -> Result<JsonObject, ProviderError> {
        observe_background(window_handle_hash, BackgroundWindow::Handle(top), "longPress", |ctx| {
            long_press_dispatch(ctx, x, y, coord_space, button, duration_ms)
        })
    }

    pub(crate) fn bg_long_press_bound(
        top: VisualTarget,
        window_handle_hash: &str,
        x: i32,
        y: i32,
        coord_space: CoordSpace,
        button: MouseButton,
        duration_ms: u64,
    ) -> Result<JsonObject, ProviderError> {
        observe_background(window_handle_hash, BackgroundWindow::Bound(top), "longPress", |ctx| {
            long_press_dispatch(ctx, x, y, coord_space, button, duration_ms)
        })
    }

    fn long_press_dispatch(
        ctx: &mut BackgroundContext<'_>,
        x: i32,
        y: i32,
        coord_space: CoordSpace,
        button: MouseButton,
        duration_ms: u64,
    ) -> Result<JsonObject, ProviderError> {
        let (target, cx, cy, sx, sy) = resolve_child_target(ctx.top, x, y, coord_space)?;
        let lparam = checked_message_lparam(cx, cy, CoordSpace::Client)?;
        let (down_msg, up_msg, _dbl_msg, mk_flag) = button_messages(button);
        let clamped_ms = duration_ms.clamp(10, MAX_LONG_PRESS_MS);

        let releases = ctx.sequence(target, |sequence| {
            sequence.post(WM_MOUSEMOVE, 0, lparam)?;
            sequence.post(down_msg, mk_flag, lparam)?;
            thread::sleep(Duration::from_millis(clamped_ms));
            sequence.post(up_msg, 0, lparam)
        })?;

        let mut out = build_bg_result(ctx.hash, target, releases);
        out.insert("button".to_string(), json!(button.as_str()));
        out.insert("durationMs".to_string(), json!(clamped_ms));
        out.insert("clientPoint".to_string(), json!({ "x": cx, "y": cy }));
        out.insert("screenPoint".to_string(), json!({ "x": sx, "y": sy }));
        Ok(out)
    }

    /// Background hover at `(x, y)` via `WM_MOUSEMOVE` + `WM_MOUSEHOVER`.
    pub fn bg_hover(
        window_handle_hash: &str,
        x: i32,
        y: i32,
        coord_space: CoordSpace,
    ) -> Result<JsonObject, ProviderError> {
        observe_background(window_handle_hash, BackgroundWindow::Lookup, "hover", |ctx| {
            hover_dispatch(ctx, x, y, coord_space)
        })
    }

    pub fn bg_hover_hwnd(
        top: HWND,
        window_handle_hash: &str,
        x: i32,
        y: i32,
        coord_space: CoordSpace,
    ) -> Result<JsonObject, ProviderError> {
        observe_background(window_handle_hash, BackgroundWindow::Handle(top), "hover", |ctx| {
            hover_dispatch(ctx, x, y, coord_space)
        })
    }

    pub(crate) fn bg_hover_bound(
        top: VisualTarget,
        window_handle_hash: &str,
        x: i32,
        y: i32,
        coord_space: CoordSpace,
    ) -> Result<JsonObject, ProviderError> {
        observe_background(window_handle_hash, BackgroundWindow::Bound(top), "hover", |ctx| {
            hover_dispatch(ctx, x, y, coord_space)
        })
    }

    fn hover_dispatch(
        ctx: &mut BackgroundContext<'_>,
        x: i32,
        y: i32,
        coord_space: CoordSpace,
    ) -> Result<JsonObject, ProviderError> {
        let (target, cx, cy, sx, sy) = resolve_child_target(ctx.top, x, y, coord_space)?;
        let lparam = checked_message_lparam(cx, cy, CoordSpace::Client)?;

        let releases = ctx.sequence(target, |sequence| {
            sequence.post(WM_MOUSEMOVE, 0, lparam)?;
            sequence.post(WM_MOUSEHOVER, 0, lparam)
        })?;

        let mut out = build_bg_result(ctx.hash, target, releases);
        out.insert("clientPoint".to_string(), json!({ "x": cx, "y": cy }));
        out.insert("screenPoint".to_string(), json!({ "x": sx, "y": sy }));
        Ok(out)
    }

    /// Background smooth drag from `(from_x, from_y)` to `(to_x, to_y)`.
    #[allow(clippy::too_many_arguments)]
    pub fn bg_drag(
        window_handle_hash: &str,
        from_x: i32,
        from_y: i32,
        to_x: i32,
        to_y: i32,
        coord_space: CoordSpace,
        button: MouseButton,
        duration_ms: u64,
        steps: usize,
    ) -> Result<JsonObject, ProviderError> {
        observe_background(window_handle_hash, BackgroundWindow::Lookup, "drag", |ctx| {
            drag_dispatch(ctx, from_x, from_y, to_x, to_y, coord_space, button, duration_ms, steps)
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn bg_drag_hwnd(
        top: HWND,
        window_handle_hash: &str,
        from_x: i32,
        from_y: i32,
        to_x: i32,
        to_y: i32,
        coord_space: CoordSpace,
        button: MouseButton,
        duration_ms: u64,
        steps: usize,
    ) -> Result<JsonObject, ProviderError> {
        observe_background(window_handle_hash, BackgroundWindow::Handle(top), "drag", |ctx| {
            drag_dispatch(ctx, from_x, from_y, to_x, to_y, coord_space, button, duration_ms, steps)
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn bg_drag_bound(
        top: VisualTarget,
        window_handle_hash: &str,
        from_x: i32,
        from_y: i32,
        to_x: i32,
        to_y: i32,
        coord_space: CoordSpace,
        button: MouseButton,
        duration_ms: u64,
        steps: usize,
    ) -> Result<JsonObject, ProviderError> {
        observe_background(window_handle_hash, BackgroundWindow::Bound(top), "drag", |ctx| {
            drag_dispatch(ctx, from_x, from_y, to_x, to_y, coord_space, button, duration_ms, steps)
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn drag_dispatch(
        ctx: &mut BackgroundContext<'_>,
        from_x: i32,
        from_y: i32,
        to_x: i32,
        to_y: i32,
        coord_space: CoordSpace,
        button: MouseButton,
        duration_ms: u64,
        steps: usize,
    ) -> Result<JsonObject, ProviderError> {
        let (target, from_cx, from_cy, from_sx, from_sy) =
            resolve_child_target(ctx.top, from_x, from_y, coord_space)?;
        let end_point = screen_point(ctx.top, to_x, to_y, coord_space)?;
        let (to_sx, to_sy) = (end_point.x, end_point.y);
        let (to_cx, to_cy) = dpi::screen_to_client_point(target, to_sx, to_sy).ok_or_else(|| {
            ProviderError::unavailable("Physical ScreenToClient query failed for drag receiver")
        })?;
        // Both endpoints use the start receiver's client space and must fit before DOWN.
        let start_lparam = checked_message_lparam(from_cx, from_cy, CoordSpace::Client)?;
        let end_lparam = checked_message_lparam(to_cx, to_cy, CoordSpace::Client)?;
        let (down_msg, up_msg, _dbl_msg, mk_flag) = button_messages(button);

        let clamped_steps = steps.clamp(1, 200);
        let clamped_duration = duration_ms.min(MAX_DRAG_DURATION_MS);
        let step_delay_ms = clamped_duration / clamped_steps as u64;
        let path = interpolate_drag_points(from_cx, from_cy, to_cx, to_cy, clamped_steps);

        let releases = ctx.sequence(target, |sequence| {
            sequence.post(WM_MOUSEMOVE, 0, start_lparam)?;
            sequence.post(down_msg, mk_flag, start_lparam)?;
            for (px, py) in &path {
                if step_delay_ms > 0 {
                    thread::sleep(Duration::from_millis(step_delay_ms));
                }
                // Interpolation between validated endpoints stays in signed 16-bit range.
                sequence.post(WM_MOUSEMOVE, mk_flag, pack_lparam_xy(*px, *py))?;
            }
            sequence.post(up_msg, 0, end_lparam)
        })?;

        let mut out = build_bg_result(ctx.hash, target, releases);
        out.insert("button".to_string(), json!(button.as_str()));
        out.insert("steps".to_string(), json!(clamped_steps));
        out.insert("durationMs".to_string(), json!(clamped_duration));
        out.insert("fromClient".to_string(), json!({ "x": from_cx, "y": from_cy }));
        out.insert("toClient".to_string(), json!({ "x": to_cx, "y": to_cy }));
        out.insert("fromScreen".to_string(), json!({ "x": from_sx, "y": from_sy }));
        out.insert("toScreen".to_string(), json!({ "x": to_sx, "y": to_sy }));
        Ok(out)
    }

    /// Background vertical (`delta_y`) and/or horizontal (`delta_x`) wheel scroll at `(x, y)`.
    /// Positive `delta_y` scrolls up (`+120` = 1 notch); negative scrolls down (`-120`).
    /// Note: Win32 `WM_MOUSEWHEEL` / `WM_MOUSEHWHEEL` take **screen** coordinates in `lParam`.
    pub fn bg_scroll(
        window_handle_hash: &str,
        x: i32,
        y: i32,
        coord_space: CoordSpace,
        delta_x: i32,
        delta_y: i32,
    ) -> Result<JsonObject, ProviderError> {
        observe_background(window_handle_hash, BackgroundWindow::Lookup, "scroll", |ctx| {
            scroll_dispatch(ctx, x, y, coord_space, delta_x, delta_y)
        })
    }

    pub fn bg_scroll_hwnd(
        top: HWND,
        window_handle_hash: &str,
        x: i32,
        y: i32,
        coord_space: CoordSpace,
        delta_x: i32,
        delta_y: i32,
    ) -> Result<JsonObject, ProviderError> {
        observe_background(window_handle_hash, BackgroundWindow::Handle(top), "scroll", |ctx| {
            scroll_dispatch(ctx, x, y, coord_space, delta_x, delta_y)
        })
    }

    pub(crate) fn bg_scroll_bound(
        top: VisualTarget,
        window_handle_hash: &str,
        x: i32,
        y: i32,
        coord_space: CoordSpace,
        delta_x: i32,
        delta_y: i32,
    ) -> Result<JsonObject, ProviderError> {
        observe_background(window_handle_hash, BackgroundWindow::Bound(top), "scroll", |ctx| {
            scroll_dispatch(ctx, x, y, coord_space, delta_x, delta_y)
        })
    }

    fn scroll_dispatch(
        ctx: &mut BackgroundContext<'_>,
        x: i32,
        y: i32,
        coord_space: CoordSpace,
        delta_x: i32,
        delta_y: i32,
    ) -> Result<JsonObject, ProviderError> {
        let (delta_x, delta_y) = super::checked_wheel_deltas(delta_x, delta_y)?;
        let (target, cx, cy, sx, sy) = resolve_child_target(ctx.top, x, y, coord_space)?;
        let releases = if delta_x == 0 && delta_y == 0 {
            // No message is encoded or posted for a zero-delta action.
            ReleaseReport::default()
        } else {
            let screen_lparam = checked_message_lparam(sx, sy, CoordSpace::Screen)?;
            ctx.sequence(target, |sequence| {
                if delta_y != 0 {
                    sequence.post(WM_MOUSEWHEEL, pack_wheel_wparam(delta_y, 0), screen_lparam)?;
                }
                if delta_x != 0 {
                    sequence.post(WM_MOUSEHWHEEL, pack_wheel_wparam(delta_x, 0), screen_lparam)?;
                }
                Ok(())
            })?
        };

        let mut out = build_bg_result(ctx.hash, target, releases);
        if delta_x == 0 && delta_y == 0 {
            out.insert("noOp".to_string(), json!(true));
            out.insert("noOpReason".to_string(), json!("zero_scroll_delta"));
        }
        out.insert("deltaX".to_string(), json!(delta_x));
        out.insert("deltaY".to_string(), json!(delta_y));
        out.insert("clientPoint".to_string(), json!({ "x": cx, "y": cy }));
        out.insert("screenPoint".to_string(), json!({ "x": sx, "y": sy }));
        Ok(out)
    }

    fn scan_code_for_vk(vk: u16) -> u8 {
        (unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC) } & 0xff) as u8
    }

    /// Background Unicode text input to `window_handle_hash` (supports ASCII, CJK, newlines).
    pub fn bg_type_text(window_handle_hash: &str, text: &str) -> Result<JsonObject, ProviderError> {
        observe_background(window_handle_hash, BackgroundWindow::Lookup, "typeText", |ctx| type_text_dispatch(ctx, text))
    }

    pub fn bg_type_text_hwnd(
        target: HWND,
        window_handle_hash: &str,
        text: &str,
    ) -> Result<JsonObject, ProviderError> {
        observe_background(window_handle_hash, BackgroundWindow::Handle(target), "typeText", |ctx| type_text_dispatch(ctx, text))
    }

    pub(crate) fn bg_type_text_bound(
        target: VisualTarget,
        window_handle_hash: &str,
        text: &str,
    ) -> Result<JsonObject, ProviderError> {
        observe_background(window_handle_hash, BackgroundWindow::Bound(target), "typeText", |ctx| type_text_dispatch(ctx, text))
    }

    fn post_text(
        sequence: &mut MessageSequence<'_, '_>, text: &str, unicode_window: bool,
    ) -> Result<(), ProviderError> {
        let mut chars = text.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\r' {
                chars.next_if_eq(&'\n');
            }
            if matches!(ch, '\r' | '\n') {
                // TranslateMessage can enqueue a second WM_CHAR for a synthetic Enter keydown.
                sequence.post(WM_CHAR, 0x0D, 1)?;
            } else if !unicode_window && ch.len_utf16() == 2 {
                // Keep the UTF-32 compatibility path for ANSI window procedures.
                sequence.post(WM_UNICHAR, ch as usize, 1)?;
            } else {
                for unit in ch.encode_utf16(&mut [0; 2]) {
                    sequence.post(WM_CHAR, usize::from(*unit), 1)?;
                }
            }
        }
        Ok(())
    }

    fn type_text_dispatch(ctx: &mut BackgroundContext<'_>, text: &str) -> Result<JsonObject, ProviderError> {
        let target = ctx.top;
        let unicode_window = unsafe { IsWindowUnicode(target) }.as_bool();
        let releases = ctx.sequence(target, |sequence| post_text(sequence, text, unicode_window))?;
        let mut out = build_bg_result(ctx.hash, target, releases);
        if text.is_empty() {
            out.insert("noOp".to_string(), json!(true));
            out.insert("noOpReason".to_string(), json!("empty_text"));
        }
        out.insert("keyboardInput".to_string(), json!(true));
        out.insert("textLength".to_string(), json!(text.chars().count()));
        Ok(out)
    }

    /// Background key press (with optional hold duration for long-pressing a key).
    pub fn bg_press_key(
        window_handle_hash: &str,
        key: &str,
        hold_ms: u64,
    ) -> Result<JsonObject, ProviderError> {
        observe_background(window_handle_hash, BackgroundWindow::Lookup, "pressKey", |ctx| press_key_dispatch(ctx, key, hold_ms))
    }

    pub fn bg_press_key_hwnd(
        target: HWND,
        window_handle_hash: &str,
        key: &str,
        hold_ms: u64,
    ) -> Result<JsonObject, ProviderError> {
        observe_background(window_handle_hash, BackgroundWindow::Handle(target), "pressKey", |ctx| press_key_dispatch(ctx, key, hold_ms))
    }

    pub(crate) fn bg_press_key_bound(
        target: VisualTarget,
        window_handle_hash: &str,
        key: &str,
        hold_ms: u64,
    ) -> Result<JsonObject, ProviderError> {
        observe_background(window_handle_hash, BackgroundWindow::Bound(target), "pressKey", |ctx| press_key_dispatch(ctx, key, hold_ms))
    }

    fn press_key_dispatch(
        ctx: &mut BackgroundContext<'_>,
        key: &str,
        hold_ms: u64,
    ) -> Result<JsonObject, ProviderError> {
        let Some(spec) = parse_virtual_key(key) else {
            let mut payload = JsonObject::new();
            payload.insert("ok".to_string(), json!(false));
            payload.insert("code".to_string(), json!("validation_failed"));
            payload.insert("message".to_string(), json!(format!("Unsupported key: {key}")));
            return Err(ProviderError::new(
                "validation_failed",
                format!("Unsupported key: {key}"),
                payload,
            ));
        };
        let target = ctx.top;
        let scan = scan_code_for_vk(spec.vk);
        let down_msg = if spec.is_alt { WM_SYSKEYDOWN } else { WM_KEYDOWN };
        let up_msg = if spec.is_alt { WM_SYSKEYUP } else { WM_KEYUP };
        let clamped_hold = hold_ms.min(MAX_LONG_PRESS_MS);

        let releases = ctx.sequence(target, |sequence| {
            sequence.post(
                down_msg,
                usize::from(spec.vk),
                build_key_lparam(scan, spec.extended, false, 1, spec.is_alt),
            )?;
            if clamped_hold > 0 {
                thread::sleep(Duration::from_millis(clamped_hold));
            }
            sequence.post(
                up_msg,
                usize::from(spec.vk),
                build_key_lparam(scan, spec.extended, true, 1, spec.is_alt),
            )
        })?;

        let mut out = build_bg_result(ctx.hash, target, releases);
        out.insert("keyboardInput".to_string(), json!(true));
        out.insert("key".to_string(), json!(key));
        out.insert("holdMs".to_string(), json!(clamped_hold));
        Ok(out)
    }

    /// Background hotkey combination (e.g. `["Ctrl", "A"]`, `["Alt", "F4"]`).
    pub fn bg_hotkey(
        window_handle_hash: &str,
        keys: &[String],
    ) -> Result<JsonObject, ProviderError> {
        observe_background(window_handle_hash, BackgroundWindow::Lookup, "hotkey", |ctx| hotkey_dispatch(ctx, keys))
    }

    pub fn bg_hotkey_hwnd(
        target: HWND,
        window_handle_hash: &str,
        keys: &[String],
    ) -> Result<JsonObject, ProviderError> {
        observe_background(window_handle_hash, BackgroundWindow::Handle(target), "hotkey", |ctx| hotkey_dispatch(ctx, keys))
    }

    pub(crate) fn bg_hotkey_bound(
        target: VisualTarget,
        window_handle_hash: &str,
        keys: &[String],
    ) -> Result<JsonObject, ProviderError> {
        observe_background(window_handle_hash, BackgroundWindow::Bound(target), "hotkey", |ctx| hotkey_dispatch(ctx, keys))
    }

    fn hotkey_dispatch(
        ctx: &mut BackgroundContext<'_>,
        keys: &[String],
    ) -> Result<JsonObject, ProviderError> {
        if keys.is_empty() {
            let mut payload = JsonObject::new();
            payload.insert("ok".to_string(), json!(false));
            payload.insert("code".to_string(), json!("validation_failed"));
            payload.insert("message".to_string(), json!("hotkey requires at least one key."));
            return Err(ProviderError::new(
                "validation_failed",
                "hotkey requires at least one key.",
                payload,
            ));
        }
        let mut specs = Vec::with_capacity(keys.len());
        for k in keys {
            let Some(spec) = parse_virtual_key(k) else {
                let mut payload = JsonObject::new();
                payload.insert("ok".to_string(), json!(false));
                payload.insert("code".to_string(), json!("validation_failed"));
                payload.insert("message".to_string(), json!(format!("Unsupported hotkey token: {k}")));
                return Err(ProviderError::new(
                    "validation_failed",
                    format!("Unsupported hotkey token: {k}"),
                    payload,
                ));
            };
            specs.push((spec, scan_code_for_vk(spec.vk)));
        }

        let target = ctx.top;
        let use_sys = specs.iter().any(|(spec, _)| spec.is_alt)
            && !specs.iter().any(|(spec, _)| spec.vk == 0x11 || spec.vk == 0xA3);

        let releases = ctx.sequence(target, |sequence| {
            // Press all keys in order and release them in reverse order.
            let down_msg = if use_sys { WM_SYSKEYDOWN } else { WM_KEYDOWN };
            let up_msg = if use_sys { WM_SYSKEYUP } else { WM_KEYUP };
            for (spec, scan) in &specs {
                sequence.post(
                    down_msg,
                    usize::from(spec.vk),
                    build_key_lparam(*scan, spec.extended, false, 1, use_sys),
                )?;
            }
            for (spec, scan) in specs.iter().rev() {
                sequence.post(
                    up_msg,
                    usize::from(spec.vk),
                    build_key_lparam(*scan, spec.extended, true, 1, use_sys),
                )?;
            }
            Ok(())
        })?;

        let mut out = build_bg_result(ctx.hash, target, releases);
        out.insert("keyboardInput".to_string(), json!(true));
        out.insert("keys".to_string(), json!(keys));
        Ok(out)
    }

    #[cfg(test)]
    mod sequence_tests {
        use super::*;

        #[derive(Default)]
        struct Sender {
            calls: Vec<(QueuedMessage, bool)>,
            rejected: Vec<usize>,
        }

        impl Sender {
            fn send(&mut self, message: QueuedMessage, cleanup: bool) -> Result<(), ProviderError> {
                self.calls.push((message, cleanup));
                if self.rejected.contains(&self.calls.len()) {
                    Err(ProviderError::new(
                        "provider_action_failed",
                        format!("queue rejected at attempt {}", self.calls.len()),
                        json!({
                            "dispatched": false, "win32Error": "test_queue_rejected",
                            "failedPrimitivePostAttempted": true,
                        })
                            .as_object().cloned().unwrap(),
                    ))
                } else {
                    Ok(())
                }
            }
        }

        fn run(
            sender: &mut Sender,
            operation: impl FnOnce(&mut MessageSequence<'_, '_>) -> Result<(), ProviderError>,
        ) -> Result<JsonObject, ProviderError> {
            observe_action(&JsonObject::new(), "win32-bg-message", "postmessage_queue_ack_only", |progress| {
                let mut send = |message, cleanup| sender.send(message, cleanup);
                let report = run_message_sequence(progress, &mut send, operation)?;
                let mut payload = JsonObject::new();
                report.attach(&mut payload);
                Ok(payload)
            })
        }

        fn run_with_identity(
            sender: &mut Sender,
            expected: TargetIdentity,
            observations: &[Option<TargetIdentity>],
            operation: impl FnOnce(&mut MessageSequence<'_, '_>) -> Result<(), ProviderError>,
        ) -> Result<JsonObject, ProviderError> {
            let mut observations = observations.iter().copied();
            let result = observe_action(
                &JsonObject::new(), "win32-bg-message", "postmessage_queue_ack_only", |progress| {
                    let mut send = |message, cleanup| {
                        post_with_identity(expected, observations.next().unwrap(), message, cleanup,
                            || sender.send(message, cleanup))
                    };
                    let report = run_message_sequence(progress, &mut send, operation)?;
                    let mut payload = JsonObject::new();
                    report.attach(&mut payload);
                    Ok(payload)
                },
            );
            assert!(observations.next().is_none(), "each planned identity sample must be consumed");
            result
        }

        fn run_with_background_identity(
            sender: &mut Sender, expected: TargetIdentity, prepared: Option<TargetIdentity>,
            receiver: TargetIdentity, observations: &[(Option<TargetIdentity>, Option<TargetIdentity>)],
        ) -> Result<JsonObject, ProviderError> {
            let mut observations = observations.iter().copied();
            let result = observe_action(
                &JsonObject::new(), "win32-bg-message", "postmessage_queue_ack_only", |progress| {
                    let top = check_background_identity(Some(expected), prepared, "prepare_top")?;
                    let mut send = |message, cleanup| {
                        let (observed_top, observed_receiver) = observations.next().unwrap();
                        post_with_background_identity(
                            Some((top, observed_top)), receiver, observed_receiver, message, cleanup,
                            || sender.send(message, cleanup),
                        )
                    };
                    let report = run_message_sequence(progress, &mut send, |sequence| {
                        sequence.post(WM_LBUTTONDOWN, MK_LBUTTON, pack_lparam_xy(4, 5))?;
                        sequence.post(WM_LBUTTONUP, 0, pack_lparam_xy(4, 5))
                    })?;
                    let mut payload = JsonObject::new();
                    report.attach(&mut payload);
                    Ok(payload)
                },
            );
            assert!(observations.next().is_none(), "each planned identity sample must be consumed");
            result
        }

        #[test]
        fn background_preparation_preserves_the_preflight_owner_without_dispatch() {
            let expected = TargetIdentity { thread: 11, process: 22 };
            let child = TargetIdentity { thread: 55, process: 22 };
            for observed in [
                None, Some(TargetIdentity { thread: 33, ..expected }),
                Some(TargetIdentity { process: 44, ..expected }),
            ] {
                let mut sender = Sender::default();
                let error = run_with_background_identity(&mut sender, expected, observed, child, &[]).unwrap_err();
                assert!(sender.calls.is_empty());
                assert_eq!(error.code, "target_not_found");
                assert_eq!(error.payload["dispatchPrimitiveAttempts"], 0);
                assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], 0);
                assert_eq!(error.payload["dispatched"], false);
                assert_eq!(error.payload["partialDispatchPossible"], false);
                assert_eq!(error.payload["targetIdentityMatched"], false);
                assert_eq!(error.payload["targetIdentityCheckPhase"], "prepare_top");
                assert_eq!(error.payload["targetIdentityScope"], "top_level_thread_process");
                assert_eq!(error.payload["degradedReason"], if observed.is_none() {
                    "message_target_identity_unavailable"
                } else {
                    "message_target_identity_changed"
                });
                assert_eq!(error.payload["failedPrimitivePostAttempted"], false);
                assert_eq!(error.payload["backgroundSafe"], false);
                assert_eq!(error.payload["verified"], false);
            }
        }

        #[test]
        fn background_bound_missing_window_retains_preparation_identity_failure() {
            let owner = (HWND::default(), TargetIdentity { thread: 11, process: 22 });
            let error = bg_type_text_bound(owner, "missing-bound-window", "unused").unwrap_err();
            assert_eq!(error.code, "target_not_found");
            assert_eq!(error.payload["targetIdentityMatched"], false);
            assert_eq!(error.payload["targetIdentityScope"], "top_level_thread_process");
            assert_eq!(error.payload["targetIdentityCheckPhase"], "prepare_top");
            assert_eq!(error.payload["degradedReason"], "message_target_identity_unavailable");
            assert_eq!(error.payload["dispatchPrimitiveAttempts"], 0);
            assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], 0);
            assert_eq!(error.payload["failedPrimitivePostAttempted"], false);
            assert_eq!(error.payload["dispatched"], false);
            assert_eq!(error.payload["cleanupAttempted"], false);
            assert_eq!(error.payload["verified"], false);
        }

        #[test]
        fn background_cleanup_top_identity_failure_preserves_original_queue_rejection() {
            let expected = TargetIdentity { thread: 11, process: 22 };
            let child = TargetIdentity { thread: 55, process: 22 };
            let mut sender = Sender { rejected: vec![2], ..Default::default() };
            let error = run_with_background_identity(
                &mut sender, expected, Some(expected), child,
                &[(Some(expected), Some(child)), (Some(expected), Some(child)), (None, Some(child))],
            ).unwrap_err();
            assert_eq!(sender.calls.len(), 2);
            assert_eq!(error.message, "queue rejected at attempt 2");
            assert_eq!(error.payload["targetIdentityMatched"], true);
            assert_eq!(error.payload["targetIdentityScope"], "thread_process");
            assert_eq!(error.payload["dispatchPrimitiveAttempts"], 2);
            assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], 1);
            assert_eq!(error.payload["dispatched"], json!(null));
            assert_eq!(error.payload["partialDispatchPossible"], true);
            assert_eq!(error.payload["cleanupPrimitiveAttempts"], 1);
            assert_eq!(error.payload["cleanupPrimitiveAcknowledgements"], 0);
            assert_eq!(error.payload["pendingReleaseCount"], 1);
            assert_eq!(error.payload["cleanupErrors"][0]["targetIdentityScope"], "top_level_thread_process");
            assert_eq!(error.payload["cleanupErrors"][0]["targetIdentityMatched"], false);
            assert_eq!(error.payload["cleanupErrors"][0]["targetIdentityCheckPhase"], "cleanup_top");
            assert_eq!(error.payload["cleanupErrors"][0]["failedPrimitivePostAttempted"], false);
            assert_eq!(error.payload["backgroundSafe"], false);
            assert_eq!(error.payload["verified"], false);
        }

        #[test]
        fn background_top_identity_blocks_original_and_cleanup_posts_to_an_unchanged_child() {
            let expected = TargetIdentity { thread: 11, process: 22 };
            let child = TargetIdentity { thread: 55, process: 22 };
            for changed in [
                None, Some(TargetIdentity { thread: 33, ..expected }),
                Some(TargetIdentity { process: 44, ..expected }),
            ] {
                for after_down in [false, true] {
                    let observations = if after_down {
                        vec![(Some(expected), Some(child)), (changed, Some(child)), (changed, Some(child))]
                    } else {
                        vec![(changed, Some(child))]
                    };
                    let mut sender = Sender::default();
                    let error = run_with_background_identity(
                        &mut sender, expected, Some(expected), child, &observations,
                    ).unwrap_err();
                    assert_eq!(sender.calls.len(), usize::from(after_down));
                    assert_eq!(error.payload["dispatchPrimitiveAttempts"], if after_down { 2 } else { 1 });
                    assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], usize::from(after_down));
                    assert_eq!(error.payload["dispatched"], if after_down { json!(null) } else { json!(false) });
                    assert_eq!(error.payload["partialDispatchPossible"], after_down);
                    assert_eq!(error.payload["targetIdentityCheckPhase"], "dispatch_top");
                    assert_eq!(error.payload["targetIdentityScope"], "top_level_thread_process");
                    assert_eq!(error.payload["failedPrimitivePostAttempted"], false);
                    assert_eq!(error.payload["pendingReleaseCount"], usize::from(after_down));
                    assert_eq!(error.payload["cleanupPrimitiveAttempts"], usize::from(after_down));
                    assert_eq!(error.payload["cleanupPrimitiveAcknowledgements"], 0);
                    assert_eq!(error.payload["backgroundSafe"], false);
                    assert_eq!(error.payload["verified"], false);
                    if after_down {
                        assert_eq!(sender.calls[0].0.kind, WM_LBUTTONDOWN);
                        assert_eq!(error.payload["cleanupErrors"][0]["targetIdentityCheckPhase"], "cleanup_top");
                        assert_eq!(error.payload["cleanupErrors"][0]["targetIdentityScope"], "top_level_thread_process");
                        assert_eq!(error.payload["cleanupErrors"][0]["failedPrimitivePostAttempted"], false);
                    }
                }
            }
            let mut sender = Sender::default();
            let completed = run_with_background_identity(
                &mut sender, expected, Some(expected), child,
                &[(Some(expected), Some(child)), (Some(expected), Some(child))],
            ).unwrap();
            assert_eq!(sender.calls.len(), 2);
            assert_eq!(sender.calls[0].0.kind, WM_LBUTTONDOWN);
            assert_eq!(sender.calls[1].0.kind, WM_LBUTTONUP);
            assert_eq!(completed["dispatched"], true);
            assert_eq!(completed["dispatchPrimitiveAcknowledgements"], 2);
            assert_eq!(completed["cleanupAttempted"], false);
            assert_eq!(completed["pendingReleaseCount"], 0);
            assert_eq!(completed["verified"], false);
        }

        #[test]
        fn dpi_scope_entry_failure_never_starts_a_message_sequence() {
            let error = observe_action(
                &JsonObject::new(), "win32-bg-message", "postmessage_queue_ack_only", |progress| {
                    let report = finish_message_dpi_scope(None, progress)?;
                    let mut payload = JsonObject::new();
                    report.attach(&mut payload);
                    Ok(payload)
                },
            ).unwrap_err();
            assert_eq!(error.code, "provider_unavailable");
            assert_eq!(error.payload["degradedReason"], json!("message_dpi_context_unavailable"));
            assert_eq!(error.payload["dispatched"], json!(false));
            assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(0));
            assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], json!(0));
            assert_eq!(error.payload["messageSequenceCompleted"], json!(false));
            assert_eq!(error.payload["dpiContextRestored"], serde_json::Value::Null);
            assert_eq!(error.payload["failedPrimitivePostAttempted"], json!(false));
            assert_eq!(error.payload["verified"], json!(false));
        }

        #[test]
        fn completed_message_acknowledgements_survive_host_dpi_restore_failure() {
            let mut sender = Sender::default();
            let error = observe_action(
                &JsonObject::new(), "win32-bg-message", "postmessage_queue_ack_only", |progress| {
                    let mut send = |message, cleanup| sender.send(message, cleanup);
                    let result = run_message_sequence(progress, &mut send, |sequence| {
                        sequence.post(WM_LBUTTONDOWN, MK_LBUTTON, pack_lparam_xy(40, 60))?;
                        sequence.post(WM_LBUTTONUP, 0, pack_lparam_xy(40, 60))
                    });
                    let report = finish_message_dpi_scope(Some((result, false)), progress)?;
                    let mut payload = JsonObject::new();
                    report.attach(&mut payload);
                    Ok(payload)
                },
            ).unwrap_err();
            assert_eq!(error.code, "provider_unavailable");
            assert_eq!(error.payload["degradedReason"], json!("message_dpi_context_restore_failed"));
            assert_eq!(error.payload["dispatched"], json!(true));
            assert_eq!(error.payload["partialDispatchPossible"], json!(false));
            assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], json!(2));
            assert_eq!(error.payload["messageSequenceCompleted"], json!(true));
            assert_eq!(error.payload["dpiContextRestored"], json!(false));
            assert_eq!(error.payload["backgroundSafe"], json!(false));
            assert_eq!(error.payload["cleanupAttempted"], json!(false));
            assert_eq!(error.payload["verified"], json!(false));
            let mut copied = JsonObject::new();
            crate::providers::action_evidence::copy_action_evidence(&error.payload, &mut copied);
            assert_eq!(copied["dpiContextRestored"], json!(false));
            assert_eq!(copied["messageSequenceCompleted"], json!(true));
        }

        #[test]
        fn dispatch_and_cleanup_failures_survive_a_second_host_dpi_restore_failure() {
            let mut sender = Sender { rejected: vec![2, 3], ..Default::default() };
            let error = observe_action(
                &JsonObject::new(), "win32-bg-message", "postmessage_queue_ack_only", |progress| {
                    let mut send = |message, cleanup| sender.send(message, cleanup);
                    let result = run_message_sequence(progress, &mut send, |sequence| {
                        sequence.post(WM_LBUTTONDOWN, MK_LBUTTON, 0)?;
                        sequence.post(WM_LBUTTONUP, 0, 0)
                    });
                    let report = finish_message_dpi_scope(Some((result, false)), progress)?;
                    let mut payload = JsonObject::new();
                    report.attach(&mut payload);
                    Ok(payload)
                },
            ).unwrap_err();
            assert_eq!(error.code, "provider_action_failed");
            assert_eq!(error.payload["win32Error"], json!("test_queue_rejected"));
            assert_eq!(error.payload["dispatched"], serde_json::Value::Null);
            assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(2));
            assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], json!(1));
            assert_eq!(error.payload["messageSequenceCompleted"], json!(false));
            assert_eq!(error.payload["dpiContextRestored"], json!(false));
            assert_eq!(error.payload["backgroundSafe"], json!(false));
            assert_eq!(error.payload["dpiContextError"]["code"], json!("message_dpi_context_restore_failed"));
            assert_eq!(error.payload["cleanupPrimitiveAttempts"], json!(1));
            assert_eq!(error.payload["cleanupPrimitiveAcknowledgements"], json!(0));
            assert_eq!(error.payload["pendingReleaseCount"], json!(1));
            assert_eq!(error.payload["cleanupErrors"][0]["win32Error"], json!("test_queue_rejected"));
            assert_eq!(error.payload["verified"], json!(false));
        }

        #[test]
        fn unavailable_preparation_identity_has_no_primitive_or_post_attempt() {
            let error = observe_action(
                &JsonObject::new(), "win32-bg-message", "postmessage_queue_ack_only", |progress| {
                    WindowMessageTarget::new(HWND::default())?
                        .post_messages(progress, &[(WM_LBUTTONDOWN, MK_LBUTTON, 0)])
                },
            ).unwrap_err();
            assert_eq!(error.code, "target_not_found");
            assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(0));
            assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], json!(0));
            assert_eq!(error.payload["dispatched"], json!(false));
            assert_eq!(error.payload["failedPrimitivePostAttempted"], json!(false));
            assert_eq!(error.payload["targetIdentityCheckPhase"], json!("prepare"));
        }

        #[test]
        fn first_identity_mismatch_never_calls_the_post_sender() {
            let expected = TargetIdentity { thread: 11, process: 22 };
            for observed in [
                None,
                Some(TargetIdentity { thread: 33, process: 22 }),
                Some(TargetIdentity { thread: 11, process: 44 }),
            ] {
                let mut sender = Sender::default();
                let error = run_with_identity(&mut sender, expected, &[observed],
                    |sequence| sequence.post(WM_LBUTTONDOWN, MK_LBUTTON, 0)).unwrap_err();
                assert!(sender.calls.is_empty());
                assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(1));
                assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], json!(0));
                assert_eq!(error.payload["dispatched"], json!(false));
                assert_eq!(error.payload["failedPrimitivePostAttempted"], json!(false));
                assert_eq!(error.payload["targetIdentityMatched"], json!(false));
                assert_eq!(error.payload["backgroundSafe"], false);
                assert_eq!(error.payload["targetIdentityCheckPhase"], json!("dispatch"));
                assert_eq!(error.payload["targetIdentityScope"], json!("thread_process"));
                assert_eq!(error.payload["cleanupPrimitiveAttempts"], json!(0));
                assert_eq!(error.payload["verified"], json!(false));
            }
        }

        #[test]
        fn identity_change_after_down_blocks_original_and_single_cleanup_release() {
            let expected = TargetIdentity { thread: 11, process: 22 };
            let changed = Some(TargetIdentity { thread: 33, process: 44 });
            let mut sender = Sender::default();
            let error = run_with_identity(&mut sender, expected, &[Some(expected), changed, changed],
                |sequence| {
                    sequence.post(WM_LBUTTONDOWN, MK_LBUTTON, pack_lparam_xy(4, 5))?;
                    sequence.post(WM_LBUTTONUP, 0, pack_lparam_xy(4, 5))
                }).unwrap_err();
            assert_eq!(sender.calls.len(), 1, "neither release may reach the changed receiver");
            assert_eq!(sender.calls[0].0.kind, WM_LBUTTONDOWN);
            assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(2));
            assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], json!(1));
            assert_eq!(error.payload["dispatched"], json!(null));
            assert_eq!(error.payload["partialDispatchPossible"], json!(true));
            assert_eq!(error.payload["targetIdentityCheckPhase"], json!("dispatch"));
            assert_eq!(error.payload["failedPrimitivePostAttempted"], json!(false));
            assert_eq!(error.payload["cleanupPrimitiveAttempts"], json!(1));
            assert_eq!(error.payload["cleanupPrimitiveAcknowledgements"], json!(0));
            assert_eq!(error.payload["pendingReleaseCount"], json!(1));
            assert_eq!(error.payload["cleanupErrors"][0]["targetIdentityMatched"], json!(false));
            assert_eq!(error.payload["cleanupErrors"][0]["targetIdentityCheckPhase"], json!("cleanup"));
            assert_eq!(error.payload["cleanupErrors"][0]["targetIdentityScope"], json!("thread_process"));
            assert_eq!(error.payload["cleanupErrors"][0]["failedPrimitivePostAttempted"], json!(false));
            assert_eq!(error.payload["backgroundSafe"], false);
            assert_eq!(error.payload["inputStateVerified"], json!(false));
        }

        #[test]
        fn matched_identity_with_queue_rejection_records_an_actual_post_attempt() {
            let expected = TargetIdentity { thread: 11, process: 22 };
            let mut sender = Sender { rejected: vec![1], ..Default::default() };
            let error = run_with_identity(&mut sender, expected, &[Some(expected)],
                |sequence| sequence.post(WM_LBUTTONDOWN, MK_LBUTTON, 0)).unwrap_err();
            assert_eq!(sender.calls.len(), 1);
            assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], json!(0));
            assert_eq!(error.payload["failedPrimitivePostAttempted"], json!(true));
            assert_eq!(error.payload["targetIdentityMatched"], json!(true));
            assert_eq!(error.payload["targetIdentityCheckPhase"], json!("dispatch"));
            assert_eq!(error.payload["cleanupPrimitiveAttempts"], json!(0));
        }

        #[test]
        fn rejected_second_utf16_unit_stops_text_without_cleanup_or_replay() {
            let mut sender = Sender { rejected: vec![2], ..Sender::default() };
            let error = run(&mut sender, |sequence| post_text(sequence, "🚀Z", true)).unwrap_err();
            let attempts: Vec<_> = sender.calls.iter().map(|(msg, cleanup)| (msg.kind, msg.wparam, *cleanup)).collect();
            assert_eq!(attempts, [(WM_CHAR, 0xD83D, false), (WM_CHAR, 0xDE80, false)]);
            assert_eq!(error.payload["dispatchPrimitiveAttempts"], 2);
            assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], 1);
            assert_eq!(error.payload["dispatched"], serde_json::Value::Null);
            assert_eq!(error.payload["partialDispatchPossible"], true);
            assert_eq!(error.payload["cleanupAttempted"], false);
            assert_eq!(error.payload["pendingReleaseCount"], 0);
        }

        #[test]
        fn ansi_text_preserves_unichar_and_posts_only_one_return_per_break() {
            let mut sender = Sender::default();
            run(&mut sender, |sequence| post_text(sequence, "a\r\n🚀\rb\n", false)).unwrap();
            let messages: Vec<_> = sender.calls.iter().map(|(msg, _)| (msg.kind, msg.wparam)).collect();
            assert_eq!(messages, [
                (WM_CHAR, 97), (WM_CHAR, 13), (WM_UNICHAR, 0x1F680),
                (WM_CHAR, 13), (WM_CHAR, 98), (WM_CHAR, 13),
            ]);
        }

        #[test]
        fn first_queue_rejection_has_no_acknowledgements_or_cleanup() {
            let mut sender = Sender { rejected: vec![1], ..Default::default() };
            let error = run(&mut sender, |sequence| sequence.post(WM_KEYDOWN, 0x11, 1)).unwrap_err();
            assert_eq!(error.payload["dispatched"], json!(false));
            assert_eq!(error.payload["partialDispatchPossible"], json!(false));
            assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(1));
            assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], json!(0));
            assert_eq!(error.payload["cleanupAttempted"], json!(false));
            assert_eq!(error.payload["cleanupDispatchAcknowledged"], json!(null));
            assert_eq!(error.payload["pendingReleaseCount"], json!(0));
            assert_eq!(sender.calls.len(), 1);
        }

        #[test]
        fn failed_later_down_releases_only_acknowledged_keys_in_reverse_order() {
            let mut sender = Sender { rejected: vec![3], ..Default::default() };
            let error = run(&mut sender, |sequence| {
                sequence.post(WM_KEYDOWN, 0x11, 1)?;
                sequence.post(WM_KEYDOWN, 0x10, 1)?;
                sequence.post(WM_KEYDOWN, 0x41, 1)
            }).unwrap_err();
            assert_eq!(error.message, "queue rejected at attempt 3");
            assert_eq!(error.payload["dispatched"], json!(null));
            assert_eq!(error.payload["partialDispatchPossible"], json!(true));
            assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(3));
            assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], json!(2));
            assert_eq!(error.payload["cleanupPrimitiveAttempts"], json!(2));
            assert_eq!(error.payload["cleanupPrimitiveAcknowledgements"], json!(2));
            assert_eq!(error.payload["cleanupDispatchAcknowledged"], json!(true));
            assert_eq!(error.payload["inputStateVerified"], json!(false));
            let releases: Vec<_> = sender.calls.iter().filter(|(_, cleanup)| *cleanup)
                .map(|(message, _)| (message.kind, message.wparam)).collect();
            assert_eq!(releases, vec![(WM_KEYUP, 0x10), (WM_KEYUP, 0x11)]);
        }

        #[test]
        fn rejected_normal_release_retains_original_error_and_releases_remaining_keys() {
            let mut sender = Sender { rejected: vec![4], ..Default::default() };
            let error = run(&mut sender, |sequence| {
                sequence.post(WM_KEYDOWN, 0x11, 1)?;
                sequence.post(WM_KEYDOWN, 0x10, 1)?;
                sequence.post(WM_KEYDOWN, 0x41, 1)?;
                sequence.post(WM_KEYUP, 0x41, 0xc000_0001)
            }).unwrap_err();
            assert_eq!(error.message, "queue rejected at attempt 4");
            assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(4));
            assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], json!(3));
            assert_eq!(error.payload["cleanupPrimitiveAttempts"], json!(3));
            assert_eq!(error.payload["cleanupPrimitiveAcknowledgements"], json!(3));
            assert_eq!(error.payload["pendingReleaseCount"], json!(0));
            assert_eq!(error.payload["verified"], json!(false));
            let releases: Vec<_> = sender.calls.iter().filter(|(_, cleanup)| *cleanup)
                .map(|(message, _)| message.wparam).collect();
            assert_eq!(releases, vec![0x41, 0x10, 0x11]);
        }

        #[test]
        fn cleanup_rejection_is_retained_without_a_second_drop_attempt() {
            let mut sender = Sender { rejected: vec![2, 3], ..Default::default() };
            let error = run(&mut sender, |sequence| {
                sequence.post(WM_LBUTTONDOWN, MK_LBUTTON, pack_lparam_xy(4, 5))?;
                sequence.post(WM_LBUTTONUP, 0, pack_lparam_xy(4, 5))
            }).unwrap_err();
            assert_eq!(sender.calls.len(), 3);
            assert_eq!(error.message, "queue rejected at attempt 2");
            assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], json!(1));
            assert_eq!(error.payload["cleanupPrimitiveAttempts"], json!(1));
            assert_eq!(error.payload["cleanupPrimitiveAcknowledgements"], json!(0));
            assert_eq!(error.payload["cleanupDispatchAcknowledged"], json!(false));
            assert_eq!(error.payload["pendingReleaseCount"], json!(1));
            assert_eq!(error.payload["cleanupErrors"][0]["primitive"], json!("PostMessageW.WM_LBUTTONUP"));
            assert_eq!(error.payload["backgroundSafe"], false);
            assert_eq!(error.payload["cleanupErrors"][0]["win32Error"], json!("test_queue_rejected"));
            assert_eq!(error.payload["inputStateVerified"], json!(false));
        }

        #[test]
        fn complete_sequence_counts_original_primitives_without_verifying_input_state() {
            let mut sender = Sender::default();
            let result = run(&mut sender, |sequence| {
                sequence.post(WM_KEYDOWN, 0x41, 1)?;
                sequence.post(WM_KEYUP, 0x41, 0xc000_0001)
            }).unwrap();
            assert_eq!(result["dispatched"], json!(true));
            assert_eq!(result["dispatchPrimitiveAttempts"], json!(2));
            assert_eq!(result["dispatchPrimitiveAcknowledgements"], json!(2));
            assert_eq!(result["verified"], json!(false));
            assert_eq!(result["inputStateVerified"], json!(false));
            assert_eq!(result["cleanupPrimitiveAttempts"], json!(0));
            assert!(sender.calls.iter().all(|(_, cleanup)| !cleanup));
        }

        #[test]
        fn mouse_cleanup_uses_last_acknowledged_position_not_rejected_move() {
            let mut sender = Sender { rejected: vec![3], ..Default::default() };
            let error = run(&mut sender, |sequence| {
                sequence.post(WM_RBUTTONDOWN, MK_RBUTTON, pack_lparam_xy(4, 5))?;
                sequence.post(WM_MOUSEMOVE, MK_RBUTTON, pack_lparam_xy(-20, 30))?;
                sequence.post(WM_MOUSEMOVE, MK_RBUTTON, pack_lparam_xy(99, 99))
            }).unwrap_err();
            let release = sender.calls.last().unwrap();
            assert_eq!(release, &(QueuedMessage { kind: WM_RBUTTONUP, wparam: 0, lparam: pack_lparam_xy(-20, 30) }, true));
            assert_eq!(error.payload["cleanupDispatchAcknowledged"], json!(true));
            assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], json!(2));
        }

        #[test]
        fn release_messages_preserve_scan_and_extended_bits_with_correct_context() {
            for (down, up, context) in [(WM_KEYDOWN, WM_KEYUP, false), (WM_SYSKEYDOWN, WM_SYSKEYUP, true)] {
                let message = QueuedMessage {
                    kind: down, wparam: 0xA5,
                    lparam: build_key_lparam(0x38, true, false, 7, true),
                };
                let release = message.release().unwrap();
                let flags = release.lparam as u32;
                assert_eq!(release.kind, up);
                assert_eq!(release.wparam, message.wparam);
                assert_eq!(flags & 0xffff, 1);
                assert_eq!((flags >> 16) & 0xff, 0x38);
                assert_eq!((flags >> 24) & 1, 1);
                assert_eq!((flags >> 29) & 1, u32::from(context));
                assert_eq!((flags >> 30) & 1, 1);
                assert_eq!((flags >> 31) & 1, 1);
                assert_eq!(flags & 0x1e00_0000, 0);
            }
        }

        #[test]
        fn callback_success_with_pending_down_is_an_error_even_if_cleanup_acknowledges() {
            let mut sender = Sender::default();
            let error = run(&mut sender, |sequence| sequence.post(WM_LBUTTONDBLCLK, MK_LBUTTON, 1)).unwrap_err();
            assert_eq!(error.code, "provider_action_failed");
            assert!(error.message.contains("without acknowledging all release"));
            assert_eq!(error.payload["dispatched"], json!(null));
            assert_eq!(error.payload["cleanupDispatchAcknowledged"], json!(true));
            assert_eq!(error.payload["verified"], json!(false));
            assert_eq!(sender.calls[1].0.kind, WM_LBUTTONUP);
        }

        #[test]
        fn repeated_down_has_one_pending_release_and_acknowledged_up_clears_it() {
            let mut sender = Sender::default();
            let error = run(&mut sender, |sequence| {
                sequence.post(WM_KEYDOWN, 0x11, 1)?;
                sequence.post(WM_KEYDOWN, 0x11, 1)?;
                sequence.post(WM_KEYDOWN, 0x41, 1)?;
                sequence.post(WM_KEYUP, 0x41, 0xc000_0001)?;
                Err(ProviderError::unavailable("later operation failed"))
            }).unwrap_err();
            assert_eq!(error.payload["cleanupPrimitiveAttempts"], json!(1));
            assert_eq!(sender.calls[4].0.wparam, 0x11);
            assert_eq!(sender.calls.len(), 5);
        }

        #[test]
        fn unwind_performs_one_best_effort_target_release() {
            let mut sender = Sender::default();
            let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = run(&mut sender, |sequence| {
                    sequence.post(WM_KEYDOWN, 0x11, 1)?;
                    panic!("test operation unwound");
                });
            }));
            assert!(panic.is_err());
            assert_eq!(sender.calls.len(), 2);
            assert_eq!(sender.calls[1].0.kind, WM_KEYUP);
            assert!(sender.calls[1].1);
        }

        #[test]
        fn queue_error_classification_does_not_label_every_failure_as_permission() {
            assert_eq!(post_error_code(windows::core::HRESULT::from_win32(ERROR_ACCESS_DENIED.0)), "permission_boundary");
            assert_eq!(post_error_code(windows::core::HRESULT::from_win32(ERROR_INVALID_WINDOW_HANDLE.0)), "target_not_found");
            assert_eq!(post_error_code(windows::core::HRESULT::from_win32(1816)), "provider_action_failed");
        }
    }
}

#[cfg(windows)]
pub use imp::{
    bg_click, bg_click_hwnd, bg_double_click, bg_double_click_hwnd, bg_drag, bg_drag_hwnd,
    bg_hotkey, bg_hotkey_hwnd, bg_hover, bg_hover_hwnd, bg_long_press, bg_long_press_hwnd,
    bg_press_key, bg_press_key_hwnd, bg_scroll, bg_scroll_hwnd, bg_type_text, bg_type_text_hwnd,
    resolve_child_target,
};

#[cfg(windows)]
pub(crate) use imp::{
    WindowMessageTarget, attach_message_cleanup_defaults,
    bg_click_bound, bg_double_click_bound, bg_long_press_bound, bg_hover_bound, bg_drag_bound,
    bg_scroll_bound, bg_type_text_bound, bg_press_key_bound, bg_hotkey_bound,
};

#[cfg(all(windows, test))]
#[path = "bg_input_dpi_tests.rs"]
mod dpi_tests;

#[cfg(all(windows, test))]
#[path = "bg_input_capture_evidence.rs"]
mod capture_evidence;

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    struct TestWindow(windows::Win32::Foundation::HWND);

    #[cfg(windows)]
    impl Drop for TestWindow {
        fn drop(&mut self) {
            let result = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(self.0) };
            let still_present = unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(self.0)) }.as_bool();
            eprintln!("[live-window-cleanup] {}", json!({
                "windowHandleHash": crate::providers::window::hash_handle_from_hwnd(self.0),
                "destroyAcknowledged": result.is_ok(), "windowPresentAfter": still_present,
                "error": result.err().map(|error| error.to_string()),
            }));
        }
    }

    #[cfg(windows)]
    struct LiveTestResources {
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
        worker: Option<std::thread::JoinHandle<()>>,
        files: Vec<std::path::PathBuf>,
    }

    #[cfg(windows)]
    impl LiveTestResources {
        fn temp_image(&mut self, label: &str) -> std::path::PathBuf {
            // These files are committed through MoveFileExW, so stage them on the workspace volume.
            let path = std::env::current_dir()
                .expect("test cwd")
                .join(format!("wcm-{label}-{}.png", crate::result::trace_id()));
            self.files.push(path.clone());
            path
        }
    }

    #[cfg(windows)]
    impl Drop for LiveTestResources {
        fn drop(&mut self) {
            let before = crate::providers::window::SessionSnapshot::capture();
            let input_before = last_input_tick();
            self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
            let joined = self.worker.take().map(|worker| worker.join().is_ok());
            let files: Vec<_> = self.files.iter().map(|path| {
                let result = std::fs::remove_file(path);
                json!({
                    "path": path.display().to_string(), "removeAcknowledged": result.is_ok(),
                    "filePresentAfter": path.try_exists().ok(),
                    "error": result.err().map(|error| error.to_string()),
                })
            }).collect();
            let after = crate::providers::window::SessionSnapshot::capture();
            let input_after = last_input_tick();
            let observation = after.observation_since(before);
            eprintln!("[live-fixture-cleanup] {}", json!({
                "workerJoinSucceeded": joined, "files": files,
                "foregroundBefore": before.foreground, "foregroundAfter": after.foreground,
                "cursorBefore": before.cursor, "cursorAfter": after.cursor,
                "foregroundPreserved": observation.foreground_preserved,
                "cursorPreserved": observation.cursor_preserved,
                "lastInputTickBefore": input_before, "lastInputTickAfter": input_after,
                "observationScope": "fixture-cleanup-session-endpoints",
                "continuousSessionAcceptancePerformed": false,
                "resourceReleaseVerified": false,
            }));
        }
    }

    #[cfg(windows)]
    fn assert_live_session_preserved(
        before: crate::providers::window::SessionSnapshot,
        payload: &crate::types::JsonObject,
    ) {
        let after = crate::providers::window::SessionSnapshot::capture();
        assert!(before.foreground.is_some(), "desktop foreground sample unavailable");
        assert!(before.cursor.is_some(), "desktop cursor sample unavailable");
        assert_eq!(after, before, "user session changed during live check: payload={payload:?}");
        assert_eq!(payload.get("foregroundPreserved"), Some(&json!(true)), "{payload:?}");
        assert_eq!(payload.get("cursorPreserved"), Some(&json!(true)), "{payload:?}");
        assert_eq!(payload.get("backgroundSafe"), Some(&json!(true)), "{payload:?}");
    }

    #[cfg(windows)]
    fn assert_live_capture_route(evidence: &crate::types::JsonObject, output_delivered: bool) {
        let route = evidence
            .get("route")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_else(|| panic!("missing capture route: {evidence:?}"));
        assert!(
            matches!(route, "wgc-d3d11" | "print-window"),
            "unsupported capture route: {route:?}; evidence={evidence:?}"
        );
        assert_eq!(evidence.get("captureProduced"), Some(&json!(true)), "{evidence:?}");
        assert_eq!(
            evidence.get("captureFrameReadbackCompleted"),
            Some(&json!(true)),
            "{evidence:?}"
        );
        assert_eq!(
            evidence.get("captureOutputDelivered"),
            Some(&json!(output_delivered)),
            "{evidence:?}"
        );
        if route == "print-window" {
            assert_eq!(
                evidence.get("printWindowFallbackAttempted"),
                Some(&json!(true)),
                "{evidence:?}"
            );
            if output_delivered {
                assert!(
                    matches!(
                        evidence.get("degradedReason").and_then(serde_json::Value::as_str),
                        Some("wgc_unavailable_used_print_window" | "wgc_black_frame_used_print_window")
                    ),
                    "PrintWindow fallback reason missing: {evidence:?}"
                );
            }
            assert!(
                evidence
                    .get("wgcError")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|error| !error.is_empty()),
                "PrintWindow fallback must retain the WGC error: {evidence:?}"
            );
            for key in [
                "frameProduced",
                "frameReadbackCompleted",
                "workerExitObserved",
                "ipcHandlesReleased",
            ] {
                assert_eq!(
                    evidence["printWindowWorker"][key],
                    json!(true),
                    "{key}: {evidence:?}"
                );
            }
            assert_eq!(
                evidence["printWindowWorker"]["pendingProcessRetained"],
                json!(false),
                "{evidence:?}"
            );
        }
    }

    #[cfg(windows)]
    fn last_input_tick() -> Option<u32> {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
        let mut info = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            ..Default::default()
        };
        unsafe { GetLastInputInfo(&mut info) }.as_bool().then_some(info.dwTime)
    }

    #[test]
    fn pack_lparam_xy_handles_positive_and_negative_coords() {
        let pos = pack_lparam_xy(320, 240);
        assert_eq!((pos & 0xffff) as i16, 320);
        assert_eq!(((pos >> 16) & 0xffff) as i16, 240);

        let neg = pack_lparam_xy(-120, -45);
        assert_eq!((neg & 0xffff) as i16, -120);
        assert_eq!(((neg >> 16) & 0xffff) as i16, -45);
    }

    #[test]
    fn checked_message_coordinates_preserve_signed_boundaries_and_negative_origins() {
        for x in [i32::from(i16::MIN), -1920, 0, i32::from(i16::MAX)] {
            for y in [i32::from(i16::MIN), -1080, 0, i32::from(i16::MAX)] {
                for space in [CoordSpace::Client, CoordSpace::Screen] {
                    let packed = checked_message_lparam(x, y, space).unwrap();
                    assert_eq!(i32::from(packed as u16 as i16), x);
                    assert_eq!(i32::from((packed >> 16) as u16 as i16), y);
                }
            }
        }
    }

    #[test]
    fn out_of_range_message_coordinates_retain_original_values_without_dispatch() {
        for value in [-32769, 32768, 40000, 65536, i32::MIN, i32::MAX] {
            for (x, y) in [(value, 1), (1, value)] {
                for space in [CoordSpace::Client, CoordSpace::Screen] {
                    let error = checked_message_lparam(x, y, space).unwrap_err();
                    assert_eq!(error.code, "validation_failed");
                    assert_eq!(error.payload["degradedReason"], json!("message_coordinate_out_of_range"));
                    assert_eq!(error.payload["messagePoint"], json!({ "x": x, "y": y }));
                    assert_eq!(error.payload["messageCoordSpace"], json!(if space == CoordSpace::Client {
                        "client"
                    } else { "screen" }));
                    assert_eq!(error.payload["messageCoordinateRange"], json!({ "min": -32768, "max": 32767 }));
                    assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(0));
                    assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], json!(0));
                    assert_eq!(error.payload["dispatched"], json!(false));
                    assert_eq!(error.payload["dispatchStage"], json!("before_dispatch"));
                    assert_eq!(error.payload["failedPrimitivePostAttempted"], json!(false));
                    assert_eq!(error.payload["cleanupPrimitiveAttempts"], json!(0));
                    assert_eq!(error.payload["inputStateVerified"], json!(false));
                    assert_eq!(error.payload["verified"], json!(false));
                }
            }
        }
    }

    #[test]
    fn drag_interpolation_between_validated_extremes_stays_encodable() {
        for steps in [1, 2, 17, 200] {
            for (from_x, from_y, to_x, to_y) in [
                (-32768, -32768, 32767, 32767),
                (32767, -32768, -32768, 32767),
                (-1920, -1080, 0, 0),
            ] {
                let points = interpolate_drag_points(from_x, from_y, to_x, to_y, steps);
                assert_eq!(points.last(), Some(&(to_x, to_y)));
                for (x, y) in points {
                    assert!(checked_message_lparam(x, y, CoordSpace::Client).is_ok());
                }
            }
        }
    }

    #[test]
    fn wheel_deltas_preserve_both_signed_limits_and_reject_overflow() {
        assert_eq!(checked_wheel_deltas(-32768, 32767).unwrap(), (i16::MIN, i16::MAX));
        assert_eq!(checked_wheel_deltas(32767, -32768).unwrap(), (i16::MAX, i16::MIN));
        for (dx, dy) in [(32768, -120), (-32769, 0), (120, 32768), (0, -32769)] {
            let err = checked_wheel_deltas(dx, dy).unwrap_err();
            assert_eq!(err.payload["deltaX"], dx);
            assert_eq!(err.payload["deltaY"], dy);
            assert_eq!(err.payload["dispatchPrimitiveAttempts"], 0);
        }
    }

    #[test]
    fn pack_wheel_wparam_encodes_signed_delta_and_modifiers() {
        let up = pack_wheel_wparam(120, 0x0008);
        assert_eq!((up & 0xffff) as u16, 0x0008);
        assert_eq!(((up >> 16) & 0xffff) as i16, 120);

        let down = pack_wheel_wparam(-120, 0);
        assert_eq!(((down >> 16) & 0xffff) as i16, -120);
    }

    #[test]
    fn build_key_lparam_sets_scan_extended_context_and_transition_bits() {
        let down = build_key_lparam(0x1C, false, false, 1, false) as u32;
        assert_eq!(down & 0xffff, 1);
        assert_eq!((down >> 16) & 0xff, 0x1C);
        assert_eq!((down >> 24) & 1, 0);
        assert_eq!((down >> 30) & 1, 0);
        assert_eq!((down >> 31) & 1, 0);

        let up_ext_alt = build_key_lparam(0x53, true, true, 1, true) as u32;
        assert_eq!((up_ext_alt >> 16) & 0xff, 0x53);
        assert_eq!((up_ext_alt >> 24) & 1, 1);
        assert_eq!((up_ext_alt >> 29) & 1, 1);
        assert_eq!((up_ext_alt >> 30) & 1, 1);
        assert_eq!((up_ext_alt >> 31) & 1, 1);
    }

    #[test]
    fn interpolate_drag_points_reaches_exact_destination() {
        let pts = interpolate_drag_points(10, 20, 110, 220, 5);
        assert_eq!(pts.len(), 5);
        assert_eq!(pts[0], (30, 60));
        assert_eq!(pts[4], (110, 220));
    }

    #[test]
    fn parse_virtual_key_and_hotkey_combo_cover_common_keys() {
        assert_eq!(parse_virtual_key("Enter").map(|k| k.vk), Some(0x0D));
        assert_eq!(parse_virtual_key("ctrl").map(|k| k.vk), Some(0x11));
        assert_eq!(parse_virtual_key("a").map(|k| k.vk), Some(0x41));
        assert_eq!(parse_virtual_key("F12").map(|k| k.vk), Some(0x7B));
        assert_eq!(parse_virtual_key("ArrowRight").map(|k| k.extended), Some(true));
        assert_eq!(parse_virtual_key("RShift").map(|k| k.extended), Some(false));
        assert!(parse_virtual_key("UnknownKeyName").is_none());

        assert_eq!(
            parse_hotkey_combo("Ctrl + Shift + S"),
            vec!["Ctrl".to_string(), "Shift".to_string(), "S".to_string()]
        );
    }

    #[test]
    fn parse_hotkey_combo_retains_empty_segments_for_complete_validation() {
        for (combo, expected) in [
            ("Ctrl++A", vec!["Ctrl", "", "A"]),
            ("+Ctrl+A", vec!["", "Ctrl", "A"]),
            ("Ctrl+A+", vec!["Ctrl", "A", ""]),
            ("Ctrl+  +A", vec!["Ctrl", "", "A"]),
            ("", vec![""]),
            (" + ", vec!["", ""]),
            ("\tCtrl + Shift + S\t", vec!["Ctrl", "Shift", "S"]),
        ] {
            assert_eq!(parse_hotkey_combo(combo), expected, "{combo:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn missing_null_and_broadcast_targets_fail_before_dispatch_with_observations() {
        let missing = bg_click("not-a-current-window", 1, 2, CoordSpace::Client, MouseButton::Left).unwrap_err();
        for error in [
            missing,
            bg_click_hwnd(windows::Win32::Foundation::HWND::default(), "null-target", 1, 2, CoordSpace::Client, MouseButton::Left).unwrap_err(),
            bg_click_hwnd(windows::Win32::UI::WindowsAndMessaging::HWND_BROADCAST, "broadcast-target", 1, 2, CoordSpace::Client, MouseButton::Left).unwrap_err(),
        ] {
            assert_eq!(error.code, "target_not_found");
            assert_eq!(error.payload["route"], json!("win32-bg-message"));
            assert_eq!(error.payload["dispatched"], json!(false));
            assert_eq!(error.payload["dispatchStage"], json!("before_dispatch"));
            assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(0));
            assert_eq!(error.payload["cleanupAttempted"], json!(false));
            assert_eq!(error.payload["inputStateVerified"], json!(false));
            assert!(error.payload.contains_key("foregroundPreserved"));
            assert!(error.payload.contains_key("cursorPreserved"));
            assert!(error.payload.contains_key("windowMinimizedBefore"));
        }
    }

    #[cfg(windows)]
    fn check_background_edit(text: &str, expected: &str) {
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DispatchMessageW, ES_AUTOVSCROLL, ES_MULTILINE, ES_WANTRETURN,
            GetWindowTextW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage, WINDOW_STYLE,
            WM_CHAR, WM_KEYFIRST, WM_KEYLAST, WS_EX_NOACTIVATE, WS_POPUP,
        };
        use windows::core::w;

        // Hidden, owned by this test thread. Pump only this edit's keyboard messages,
        // including any additional WM_CHAR generated by a normal TranslateMessage loop.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE, w!("EDIT"), w!(""),
                WS_POPUP | WINDOW_STYLE((ES_MULTILINE | ES_WANTRETURN | ES_AUTOVSCROLL) as u32),
                0, 0, 400, 160, None, None, None, None,
            )
        }.unwrap();
        let _window = TestWindow(hwnd);
        let hash = crate::providers::window::hash_handle_from_hwnd(hwnd);
        let receipt = bg_type_text_hwnd(hwnd, &hash, text).unwrap();
        assert_eq!(receipt["dispatched"], true);
        assert_eq!(receipt["verified"], false);
        let mut message = MSG::default();
        let mut messages = Vec::new();
        while unsafe { PeekMessageW(&mut message, Some(hwnd), WM_KEYFIRST, WM_KEYLAST, PM_REMOVE) }.as_bool() {
            messages.push((message.message, message.wParam.0));
            assert!(messages.len() < 64, "unexpected input loop");
            let _ = unsafe { TranslateMessage(&message) };
            unsafe { DispatchMessageW(&message) };
        }
        let mut buffer = [0u16; 128];
        let count = unsafe { GetWindowTextW(hwnd, &mut buffer) } as usize;
        assert_eq!(String::from_utf16(&buffer[..count]).unwrap(), expected, "{messages:?}");
        let units: Vec<_> = expected.replace("\r\n", "\r").encode_utf16().map(|u| (WM_CHAR, usize::from(u))).collect();
        assert_eq!(messages, units);
        assert_eq!(receipt["dispatchPrimitiveAcknowledgements"], units.len());
        assert_eq!(receipt["textLength"], text.chars().count());
    }

    #[cfg(windows)]
    #[test]
    fn background_edit_receives_each_line_break_once_in_order() {
        check_background_edit("甲\r\n乙\n丙\r丁\n\n", "甲\r\n乙\r\n丙\r\n丁\r\n\r\n");
    }

    #[cfg(windows)]
    #[test]
    fn background_edit_receives_supplementary_characters_in_order() {
        check_background_edit("A🚀乙𠮷Z", "A🚀乙𠮷Z");
    }

    #[cfg(windows)]
    #[test]
    fn live_background_window_receives_mouse_keyboard_and_wgc_without_stealing_focus() {
        use std::sync::{Arc, Mutex, mpsc};
        use std::thread;
        use std::time::Duration;
        use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
        use windows::Win32::Graphics::Gdi::{COLOR_ACTIVECAPTION, HBRUSH};
        use windows::Win32::Graphics::Gdi::ClientToScreen;
        use windows::Win32::UI::WindowsAndMessaging::{
            CS_DBLCLKS, CreateWindowExW, DefWindowProcW, DispatchMessageW,
            GetPhysicalCursorPos, GetForegroundWindow, HWND_BOTTOM, MSG, PM_REMOVE, PeekMessageW,
            RegisterClassW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
            SetWindowPos, ShowWindow, TranslateMessage, WM_CHAR, WM_KEYDOWN, WM_LBUTTONDBLCLK,
            WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL,
            WM_RBUTTONDOWN, WNDCLASSW, WS_CHILD, WS_EX_NOACTIVATE, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
        };
        use windows::core::PCWSTR;

        let sample_physical_cursor = || {
            crate::providers::dpi::with_per_monitor_v2(|| {
                let mut point = POINT::default();
                unsafe { GetPhysicalCursorPos(&mut point) }.unwrap();
                point
            }).unwrap()
        };

        static EVENTS: std::sync::OnceLock<Mutex<Vec<(u32, usize, isize)>>> =
            std::sync::OnceLock::new();
        static RECEIVER_EVENTS: std::sync::OnceLock<Mutex<Vec<(isize, u32, isize)>>> =
            std::sync::OnceLock::new();

        unsafe extern "system" fn test_wnd_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            match msg {
                WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN
                | WM_MOUSEHWHEEL | WM_MOUSEWHEEL | WM_KEYDOWN | WM_KEYUP | WM_CHAR => {
                    if let Some(lock) = EVENTS.get()
                        && let Ok(mut guard) = lock.lock()
                    {
                        guard.push((msg, wparam.0, lparam.0));
                    }
                }
                _ => {}
            }
            if matches!(msg, WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP)
                && let Some(lock) = RECEIVER_EVENTS.get()
                && let Ok(mut guard) = lock.lock()
            {
                guard.push((hwnd.0 as isize, msg, lparam.0));
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        let log = EVENTS.get_or_init(|| Mutex::new(Vec::new()));
        if let Ok(mut g) = log.lock() {
            g.clear();
        }
        let receiver_log = RECEIVER_EVENTS.get_or_init(|| Mutex::new(Vec::new()));
        receiver_log.lock().unwrap().clear();

        let before_fg = unsafe { GetForegroundWindow() };
        let _ = crate::providers::dpi::ensure_per_monitor_v2_dpi_awareness();
        let before_cursor = sample_physical_cursor();
        let before_fixture = crate::providers::window::SessionSnapshot {
            foreground: (!before_fg.is_invalid()).then_some(before_fg.0 as isize),
            cursor: Some((before_cursor.x, before_cursor.y)),
        };
        let input_before_fixture = last_input_tick();

        let (tx, rx) = mpsc::channel::<(isize, isize, isize)>();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            let class_name: Vec<u16> = format!("WcmBgTestWnd_{}\0", std::process::id())
                .encode_utf16()
                .collect();
            let title: Vec<u16> = "WCM Background Test\0".encode_utf16().collect();
            let wc = WNDCLASSW {
                style: CS_DBLCLKS,
                lpfnWndProc: Some(test_wnd_proc),
                hbrBackground: HBRUSH((COLOR_ACTIVECAPTION.0 + 1) as *mut std::ffi::c_void),
                lpszClassName: PCWSTR(class_name.as_ptr()),
                ..Default::default()
            };
            let _ = unsafe { RegisterClassW(&wc) };
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_NOACTIVATE,
                    PCWSTR(class_name.as_ptr()),
                    PCWSTR(title.as_ptr()),
                    WS_OVERLAPPEDWINDOW,
                    40,
                    40,
                    320,
                    240,
                    None,
                    None,
                    None,
                    None,
                )
            };
            let Ok(hwnd) = hwnd else {
                let _ = tx.send((0, 0, 0));
                return;
            };
            let _window_guard = TestWindow(hwnd);
            let create_child = |left| unsafe {
                CreateWindowExW(
                    WS_EX_NOACTIVATE, PCWSTR(class_name.as_ptr()), PCWSTR(title.as_ptr()),
                    WS_CHILD | WS_VISIBLE, left, 145, 60, 30, Some(hwnd), None, None, None,
                )
            };
            let Ok(start_child) = create_child(20) else {
                let _ = tx.send((0, 0, 0));
                return;
            };
            let _start_child_guard = TestWindow(start_child);
            let Ok(end_child) = create_child(190) else {
                let _ = tx.send((0, 0, 0));
                return;
            };
            let _end_child_guard = TestWindow(end_child);
            let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
            let _ = unsafe {
                SetWindowPos(
                    hwnd,
                    Some(HWND_BOTTOM),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                )
            };
            let _ = tx.send((hwnd.0 as isize, start_child.0 as isize, end_child.0 as isize));
            let mut msg = MSG::default();
            while !stop_bg.load(std::sync::atomic::Ordering::Relaxed) {
                while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                    let _ = unsafe { TranslateMessage(&msg) };
                    unsafe { DispatchMessageW(&msg) };
                }
                thread::sleep(Duration::from_millis(5));
            }
        });
        let mut resources = LiveTestResources { stop, worker: Some(handle), files: Vec::new() };

        let (raw, start_raw, end_raw) = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_ne!(raw, 0, "failed to create background test window");
        let hwnd = HWND(raw as *mut std::ffi::c_void);
        let hash = crate::providers::window::hash_handle_from_hwnd(hwnd);
        thread::sleep(Duration::from_millis(60));
        let after_fixture = crate::providers::window::SessionSnapshot::capture();
        let input_after_fixture = last_input_tick();
        println!("live-preflight-evidence={}", json!({
            "stage": "fixture_setup",
            "foregroundBefore": before_fixture.foreground, "foregroundAfter": after_fixture.foreground,
            "cursorBefore": before_fixture.cursor, "cursorAfter": after_fixture.cursor,
            "lastInputTickBefore": input_before_fixture, "lastInputTickAfter": input_after_fixture,
            "cursorCoordinateUnits": "physical_pixels", "cursorSamplingApi": "GetPhysicalCursorPos",
            "cursorSampleDpiAwareness": "per_monitor_v2",
            "actionPrimitiveAttempted": false, "windowOperationsPerformed": true,
            "systemInputDispatched": false, "strictSessionAcceptancePerformed": false,
            "realApplicationAcceptancePerformed": false,
        }));

        // Reject actual receiver-space overflow before posting MOVE or DOWN.
        for action in ["click", "drag"] {
            let before = crate::providers::window::SessionSnapshot::capture();
            let input_before = last_input_tick();
            let error = match action {
                "click" => bg_click_hwnd(hwnd, &hash, 40000, 50, CoordSpace::Client, MouseButton::Left),
                "drag" => bg_drag_hwnd(hwnd, &hash, 20, 20, 40000, 50, CoordSpace::Client, MouseButton::Left, 0, 2),
                _ => unreachable!(),
            }.unwrap_err();
            let after = crate::providers::window::SessionSnapshot::capture();
            let input_after = last_input_tick();
            println!("live-preflight-evidence={}", json!({
                "stage": "validation_rejection", "action": action,
                "foregroundBefore": before.foreground, "foregroundAfter": after.foreground,
                "cursorBefore": before.cursor, "cursorAfter": after.cursor,
                "lastInputTickBefore": input_before, "lastInputTickAfter": input_after,
                "cursorCoordinateUnits": "physical_pixels", "cursorSamplingApi": "GetPhysicalCursorPos",
                "cursorSampleDpiAwareness": "per_monitor_v2",
                "fixtureForegroundBefore": before_fixture.foreground,
                "fixtureCursorBefore": before_fixture.cursor, "fixtureLastInputTickBefore": input_before_fixture,
                "error": { "code": error.code, "message": error.message }, "provider": error.payload,
                "systemInputDispatched": false, "strictSessionAcceptancePerformed": false,
                "realApplicationAcceptancePerformed": false,
            }));
            assert_eq!(error.code, "validation_failed");
            assert_eq!(error.payload["degradedReason"], json!("message_coordinate_out_of_range"));
            assert_eq!(error.payload["messagePoint"]["x"], json!(40000));
            assert_eq!(error.payload["messageCoordSpace"], json!("client"));
            assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(0));
            assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], json!(0));
            assert_eq!(error.payload["failedPrimitivePostAttempted"], json!(false));
            assert_eq!(error.payload["cleanupPrimitiveAttempts"], json!(0));
            assert_live_session_preserved(before, &error.payload);
        }

        // Execute full background interaction suite on the non-activated window.
        let click = bg_click_hwnd(hwnd, &hash, 50, 50, CoordSpace::Client, MouseButton::Left).unwrap();
        assert_eq!(click.get("backgroundSafe"), Some(&json!(true)), "{click:?}");
        let rclick = bg_click_hwnd(hwnd, &hash, 60, 60, CoordSpace::Client, MouseButton::Right).unwrap();
        assert_eq!(rclick.get("backgroundSafe"), Some(&json!(true)), "{rclick:?}");
        let dbl = bg_double_click_hwnd(hwnd, &hash, 70, 70, CoordSpace::Client, MouseButton::Left).unwrap();
        assert_eq!(dbl.get("backgroundSafe"), Some(&json!(true)), "{dbl:?}");
        let lp = bg_long_press_hwnd(hwnd, &hash, 80, 80, CoordSpace::Client, MouseButton::Left, 25).unwrap();
        assert_eq!(lp.get("backgroundSafe"), Some(&json!(true)), "{lp:?}");
        let drag = bg_drag_hwnd(hwnd, &hash, 20, 20, 120, 120, CoordSpace::Client, MouseButton::Left, 20, 4).unwrap();
        assert_eq!(drag.get("backgroundSafe"), Some(&json!(true)), "{drag:?}");
        let before_scroll = crate::providers::window::SessionSnapshot::capture();
        let input_before_scroll = last_input_tick();
        let scroll = bg_scroll_hwnd(hwnd, &hash, 50, 50, CoordSpace::Client, 0, -120).unwrap();
        let input_after_scroll = last_input_tick();
        let after_scroll = crate::providers::window::SessionSnapshot::capture();
        assert_eq!(scroll.get("backgroundSafe"), Some(&json!(true)),
            "scroll session samples: {before_scroll:?} -> {after_scroll:?}; input ticks: {input_before_scroll:?} -> {input_after_scroll:?}; payload={scroll:?}");
        let typed = bg_type_text_hwnd(hwnd, &hash, "你好A").unwrap();
        assert_eq!(typed.get("backgroundSafe"), Some(&json!(true)), "{typed:?}");
        let hk = bg_hotkey_hwnd(hwnd, &hash, &["Ctrl".to_string(), "A".to_string()]).unwrap();
        assert_eq!(hk.get("backgroundSafe"), Some(&json!(true)), "{hk:?}");
        let alt_ctrl = bg_hotkey_hwnd(hwnd, &hash, &["Alt".to_string(), "Ctrl".to_string(), "A".to_string()]).unwrap();
        assert_eq!(alt_ctrl["dispatchPrimitiveAcknowledgements"], json!(6));
        assert_eq!(alt_ctrl["cleanupAttempted"], json!(false));
        assert_live_session_preserved(crate::providers::window::SessionSnapshot {
            foreground: (!before_fg.is_invalid()).then_some(before_fg.0 as isize),
            cursor: Some((before_cursor.x, before_cursor.y)),
        }, &alt_ctrl);

        let cross_child_drag = bg_drag_hwnd(hwnd, &hash, 30, 155, 200, 155, CoordSpace::Client, MouseButton::Left, 0, 2).unwrap();
        assert_eq!(cross_child_drag["resolvedChildHash"], json!(crate::providers::window::hash_handle_from_hwnd(
            HWND(start_raw as *mut std::ffi::c_void)
        )));
        assert_eq!(cross_child_drag["fromClient"], json!({ "x": 10, "y": 10 }));
        assert_eq!(cross_child_drag["toClient"], json!({ "x": 180, "y": 10 }));
        assert_eq!(cross_child_drag["dispatchPrimitiveAcknowledgements"], json!(5));
        assert_eq!(cross_child_drag["cleanupAttempted"], json!(false));
        assert_eq!(cross_child_drag["inputStateVerified"], json!(false));

        // Legacy Maa routing must report queue acknowledgements and deliver the
        // documented horizontal wheel signs without using the physical pointer.
        let mut screen_point = POINT { x: 135, y: 55 };
        assert!(unsafe { ClientToScreen(hwnd, &mut screen_point) }.as_bool());
        let runtime = crate::runtime::Runtime::new(crate::types::RuntimeEnv::new());
        runtime.set_target("invalid-maa-scroll", json!({
            "route": "maa", "windowHandleHash": hash,
            "bounds": { "left": 39990, "top": 30, "width": 20, "height": 20 }
        }).as_object().cloned().unwrap());
        let invalid_maa_scroll = runtime.run_tool("action.scroll", &json!({
            "targetId": "invalid-maa-scroll", "direction": "right", "amount": 1,
        }));
        assert_eq!(invalid_maa_scroll["ok"], json!(false), "{invalid_maa_scroll:?}");
        assert_eq!(invalid_maa_scroll["error"]["code"], json!("validation_failed"));
        assert_eq!(invalid_maa_scroll["evidence"]["adapter"], json!("maa"));
        assert_eq!(invalid_maa_scroll["evidence"]["messagePoint"], json!({ "x": 40000, "y": 40 }));
        assert_eq!(invalid_maa_scroll["evidence"]["messageCoordSpace"], json!("screen"));
        assert_eq!(invalid_maa_scroll["evidence"]["dispatchPrimitiveAttempts"], json!(0));
        assert_eq!(invalid_maa_scroll["evidence"]["dispatched"], json!(false));
        assert_eq!(invalid_maa_scroll["evidence"]["cleanupPrimitiveAttempts"], json!(0));
        assert_live_session_preserved(crate::providers::window::SessionSnapshot {
            foreground: (!before_fg.is_invalid()).then_some(before_fg.0 as isize),
            cursor: Some((before_cursor.x, before_cursor.y)),
        }, invalid_maa_scroll["evidence"].as_object().unwrap());
        runtime.set_target("legacy-maa", json!({
            "route": "maa", "windowHandleHash": hash,
            "bounds": { "left": screen_point.x - 10, "top": screen_point.y - 10, "width": 20, "height": 20 }
        }).as_object().cloned().unwrap());
        let legacy_input_before = last_input_tick();
        let legacy_click = runtime.run_tool("action.click", &json!({ "targetId": "legacy-maa" }));
        let legacy_input_after = last_input_tick();
        assert_eq!(legacy_click["ok"], json!(true), "{legacy_click:?}");
        for section in ["data", "evidence"] {
            assert_eq!(legacy_click[section]["route"], json!("win32-bg-message"));
            assert_eq!(legacy_click[section]["adapter"], json!("maa"));
            assert_eq!(legacy_click[section]["dispatched"], json!(true));
            assert_eq!(legacy_click[section]["dispatchPrimitiveAcknowledgements"], json!(2));
            assert_eq!(legacy_click[section]["cleanupPrimitiveAttempts"], json!(0));
            assert_eq!(legacy_click[section]["targetIdentityScope"], json!("thread_process"));
            assert_eq!(legacy_click[section]["verified"], json!(false));
            assert_eq!(legacy_click[section]["backgroundSafe"], json!(true),
                "legacy click session observation; input ticks: {legacy_input_before:?} -> {legacy_input_after:?}; {legacy_click:?}");
        }
        for (direction, amount, dx) in [("left", 1, -120), ("right", 2, 240)] {
            let input_before = last_input_tick();
            let result = runtime.run_tool("action.scroll", &json!({
                "targetId": "legacy-maa", "direction": direction, "amount": amount
            }));
            let input_after = last_input_tick();
            assert_eq!(result["ok"], json!(true), "{result:?}");
            assert_eq!(result["data"]["wheelDelta"]["dx"], json!(dx));
            assert_eq!(result["evidence"]["dispatchPrimitiveAcknowledgements"], json!(1));
            assert_eq!(result["evidence"]["verified"], json!(false));
            assert_eq!(result["evidence"]["backgroundSafe"], json!(true),
                "legacy scroll session observation; input ticks: {input_before:?} -> {input_after:?}; {result:?}");
        }

        // Also verify background screenshot capture (WGC + D3D11 or PrintWindow fallback)
        // does not steal focus.
        let tmp = resources.temp_image("bg-live");
        let before_shot = crate::providers::window::SessionSnapshot::capture();
        let input_before = last_input_tick();
        let shot = crate::providers::screenshot::screenshot_capture(&hash, &tmp).unwrap();
        let after_shot = crate::providers::window::SessionSnapshot::capture();
        let input_after = last_input_tick();
        assert_eq!(after_shot, before_shot,
            "session changed during screenshot; last input ticks: {input_before:?} -> {input_after:?}");
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(shot.get("ok"), Some(&json!(true)));
        assert_live_session_preserved(before_shot, &shot);

        thread::sleep(Duration::from_millis(60));

        let after_fg = unsafe { GetForegroundWindow() };
        assert_ne!(
            after_fg, hwnd,
            "background test window must never become the foreground window"
        );
        assert_eq!(after_fg, before_fg, "foreground changed during background input suite");
        let after_cursor = sample_physical_cursor();
        assert_eq!((after_cursor.x, after_cursor.y), (before_cursor.x, before_cursor.y));
        assert_eq!(shot.get("foregroundPreserved"), Some(&json!(true)));
        assert_eq!(shot.get("cursorPreserved"), Some(&json!(true)));

        let recorded = log.lock().unwrap().clone();
        let receivers = receiver_log.lock().unwrap().clone();
        drop(resources);

        assert!(recorded.iter().any(|(m, _, _)| *m == WM_LBUTTONDOWN));
        assert!(recorded.iter().any(|(m, _, _)| *m == WM_LBUTTONUP));
        assert!(recorded.iter().any(|(m, _, _)| *m == WM_LBUTTONDBLCLK));
        assert!(recorded.iter().any(|(m, _, _)| *m == WM_RBUTTONDOWN));
        assert!(recorded.iter().any(|(m, _, _)| *m == WM_MOUSEWHEEL));
        assert!(recorded.iter().any(|(m, _, l)| *m == WM_LBUTTONDOWN && *l == pack_lparam_xy(135, 55)));
        for delta in [-120_i16, 240_i16] {
            assert!(recorded.iter().any(|(m, w, l)| {
                *m == WM_MOUSEHWHEEL && ((*w >> 16) as u16 as i16) == delta
                    && *l == pack_lparam_xy(screen_point.x, screen_point.y)
            }), "legacy horizontal wheel delta {delta} was not received");
        }
        assert!(recorded.iter().any(|(m, _, _)| *m == WM_KEYDOWN));
        assert!(recorded.iter().filter(|(m, _, _)| matches!(*m, WM_KEYDOWN | WM_KEYUP))
            .all(|(_, _, l)| (l >> 29) & 1 == 0), "ordinary key messages must have context=0");
        assert!(receivers.iter().any(|(receiver, msg, point)| *receiver == start_raw
            && *msg == WM_LBUTTONUP && *point == pack_lparam_xy(180, 10)),
            "cross-child drag must release in the start receiver's coordinate space");
        assert!(receivers.iter().all(|(receiver, _, _)| *receiver != end_raw),
            "cross-child drag must not retarget the endpoint child");
        assert!(recorded.iter().any(|(m, w, _)| *m == WM_CHAR && *w == '你' as usize));
        assert!(recorded.iter().any(|(m, w, _)| *m == WM_CHAR && *w == '好' as usize));
    }

    #[cfg(windows)]
    #[test]
    fn live_windows11_occluded_and_minimized_acceptance_matrix() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as AtomicOrdering};
        use std::sync::{Arc, mpsc};
        use std::thread;
        use std::time::Duration;

        use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
        use windows::Win32::Graphics::Gdi::{
            BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect,
            PAINTSTRUCT,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect,
            GetForegroundWindow, GetWindow, GW_HWNDPREV, GW_HWNDNEXT, GW_OWNER, GWL_EXSTYLE,
            HWND_BOTTOM, MSG, PM_REMOVE, PeekMessageW,
            RegisterClassW, SW_SHOWMINNOACTIVE, SWP_NOACTIVATE, SWP_NOMOVE,
            SWP_NOSIZE, SWP_NOOWNERZORDER, SWP_NOZORDER, SWP_SHOWWINDOW,
            SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage,
            WM_LBUTTONDOWN, WM_PAINT, WNDCLASSW, WS_OVERLAPPEDWINDOW,
            WS_EX_NOACTIVATE, WS_EX_TOPMOST, GWLP_USERDATA, GetWindowLongPtrW, IsIconic, IsWindow, IsWindowVisible,
        };
        use windows::core::PCWSTR;

        use crate::providers::screenshot::{
            CaptureOptions, MinimizedStrategy, screenshot_capture_with_options,
        };
        use crate::providers::bg_input::capture_evidence::{capture_record, read_original_png};
        use crate::runtime::Runtime;
        use crate::types::{JsonObject, RuntimeEnv};

        struct PaintState {
            is_occluder: bool,
            clicks: AtomicUsize,
        }

        fn occlusion_snapshot(target: HWND, occluder: HWND) -> JsonObject {
            let target_rect = crate::providers::dpi::window_rect_in_screen(target);
            let occluder_rect = crate::providers::dpi::window_rect_in_screen(occluder);
            let target_client = crate::providers::dpi::client_rect_in_screen(target);
            let occluder_client = crate::providers::dpi::client_rect_in_screen(occluder);
            let predecessor = unsafe { GetWindow(target, GW_HWNDPREV) };
            let successor = unsafe { GetWindow(occluder, GW_HWNDNEXT) };
            let owner = unsafe { GetWindow(occluder, GW_OWNER) };
            let mut query_errors = Vec::new();
            for (operation, available) in [
                ("target.physical_outer_rect", target_rect.is_some()),
                ("occluder.physical_outer_rect", occluder_rect.is_some()),
                ("target.physical_client_rect", target_client.is_some()),
                ("occluder.physical_client_rect", occluder_client.is_some()),
            ] {
                if !available {
                    query_errors.push(json!({ "operation": operation, "observationUnavailable": true }));
                }
            }
            for (operation, result) in [
                ("GetWindow.target.predecessor", &predecessor),
                ("GetWindow.occluder.successor", &successor),
                ("GetWindow.occluder.owner", &owner),
            ] {
                if let Err(error) = result {
                    query_errors.push(json!({
                        "operation": operation, "error": error.to_string(),
                        "hresult": format!("0x{:08X}", error.code().0 as u32),
                    }));
                }
            }
            json!({
                "targetRect": target_rect.map(|rect| rect.to_bounds_object()),
                "occluderRect": occluder_rect.map(|rect| rect.to_bounds_object()),
                "targetClientRect": target_client.map(|rect| rect.to_bounds_object()),
                "occluderClientRect": occluder_client.map(|rect| rect.to_bounds_object()),
                "targetContainedByOccluder": target_rect.zip(occluder_rect).map(|(target, occluder)| {
                    occluder.left <= target.left && occluder.top <= target.top
                        && occluder.right >= target.right && occluder.bottom >= target.bottom
                }),
                "targetClientCoveredByOccluderClient": target_client.zip(occluder_client).map(|(target, occluder)| {
                    occluder.left <= target.left && occluder.top <= target.top
                        && occluder.right >= target.right && occluder.bottom >= target.bottom
                }),
                "occluderOwnedByTarget": owner.as_ref().ok().map(|owner| *owner == target),
                "occluderImmediatelyAboveTarget": predecessor.as_ref().ok().zip(successor.as_ref().ok())
                    .map(|(predecessor, successor)| *predecessor == occluder && *successor == target),
                "targetPresent": unsafe { IsWindow(Some(target)) }.as_bool(),
                "occluderPresent": unsafe { IsWindow(Some(occluder)) }.as_bool(),
                "targetVisible": unsafe { IsWindowVisible(target) }.as_bool(),
                "occluderVisible": unsafe { IsWindowVisible(occluder) }.as_bool(),
                "targetMinimized": unsafe { IsIconic(target) }.as_bool(),
                "occluderMinimized": unsafe { IsIconic(occluder) }.as_bool(),
                "targetTopmost": unsafe { GetWindowLongPtrW(target, GWL_EXSTYLE) } & WS_EX_TOPMOST.0 as isize != 0,
                "occluderTopmost": unsafe { GetWindowLongPtrW(occluder, GWL_EXSTYLE) } & WS_EX_TOPMOST.0 as isize != 0,
                "queryComplete": query_errors.is_empty(),
                "queryErrors": query_errors,
                "observationScope": "physical-outer-and-client-rects-and-immediate-owned-neighbor-snapshot",
                "continuousOcclusionVerified": false,
            }).as_object().unwrap().clone()
        }

        fn assert_occlusion_snapshot(snapshot: &JsonObject) {
            for key in [
                "targetContainedByOccluder", "targetClientCoveredByOccluderClient",
                "occluderOwnedByTarget", "occluderImmediatelyAboveTarget",
                "targetPresent", "occluderPresent", "targetVisible", "occluderVisible", "queryComplete",
            ] {
                assert_eq!(snapshot[key], json!(true), "{key}: {snapshot:?}");
            }
            for key in ["targetTopmost", "occluderTopmost", "targetMinimized", "occluderMinimized"] {
                assert_eq!(snapshot[key], json!(false), "{key}: {snapshot:?}");
            }
        }

        fn assert_observed_wake_boundary(payload: &JsonObject) {
            let absolute = payload.get("wakeZOrderAtBottom") == Some(&json!(true));
            let above_shell = payload.get("wakeZOrderAtBottom") == Some(&json!(false))
                && payload.get("wakeZOrderAboveShell") == Some(&json!(true));
            assert!(absolute || above_shell, "{payload:?}");
            assert_eq!(payload["wakeZOrderBoundary"], json!(if absolute {
                "absolute_bottom"
            } else {
                "immediate_shell_predecessor"
            }));
            assert_eq!(payload["wakeZOrderObservationScope"],
                json!("non_topmost_top_level_absolute_or_immediate_shell_neighbor_snapshot"));
        }

        unsafe extern "system" fn acceptance_wnd_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const PaintState;
            if !ptr.is_null() {
                let state = unsafe { &*ptr };
                match msg {
                    WM_LBUTTONDOWN if !state.is_occluder => {
                        state.clicks.fetch_add(1, AtomicOrdering::SeqCst);
                        let _ = unsafe { InvalidateRect(Some(hwnd), None, true) };
                    }
                    WM_PAINT => {
                        let mut ps = PAINTSTRUCT::default();
                        let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
                        let mut rc = RECT::default();
                        let _ = unsafe { GetClientRect(hwnd, &mut rc) };
                        let color = if state.is_occluder {
                            // Solid RED occluder (COLORREF is 0x00BBGGRR)
                            COLORREF(0x0014_14DC)
                        } else if state.clicks.load(AtomicOrdering::SeqCst).is_multiple_of(2) {
                            // Solid GREEN initial target
                            COLORREF(0x0014_C814)
                        } else {
                            // Solid BLUE post-click target
                            COLORREF(0x00F0_5014)
                        };
                        let brush = unsafe { CreateSolidBrush(color) };
                        let _ = unsafe { FillRect(hdc, &rc, brush) };
                        let _ = unsafe { DeleteObject(brush.into()) };
                        let _ = unsafe { EndPaint(hwnd, &ps) };
                        return LRESULT(0);
                    }
                    _ => {}
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        let target_state = Arc::new(PaintState {
            is_occluder: false,
            clicks: AtomicUsize::new(0),
        });
        let occluder_state = Arc::new(PaintState {
            is_occluder: true,
            clicks: AtomicUsize::new(0),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let t_state_bg = Arc::clone(&target_state);
        let o_state_bg = Arc::clone(&occluder_state);
        let (tx, rx) = mpsc::channel::<(isize, isize, JsonObject)>();
        let before_fixture = crate::providers::window::SessionSnapshot::capture();
        let input_before_fixture = last_input_tick();

        let handle = thread::spawn(move || {
            let class_name: Vec<u16> = format!("WcmAcceptWin_{}\0", std::process::id())
                .encode_utf16()
                .collect();
            let hinst = HINSTANCE::default();
            let wc = WNDCLASSW {
                lpfnWndProc: Some(acceptance_wnd_proc),
                hInstance: hinst,
                lpszClassName: PCWSTR(class_name.as_ptr()),
                ..Default::default()
            };
            let _ = unsafe { RegisterClassW(&wc) };

            let target_title: Vec<u16> = "WCM Acceptance Target\0".encode_utf16().collect();
            let occluder_title: Vec<u16> = "WCM Acceptance Occluder\0".encode_utf16().collect();

            let target_hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_NOACTIVATE,
                    PCWSTR(class_name.as_ptr()),
                    PCWSTR(target_title.as_ptr()),
                    WS_OVERLAPPEDWINDOW,
                    140,
                    140,
                    320,
                    240,
                    None,
                    None,
                    Some(hinst),
                    None,
                )
                .expect("create target test window")
            };
            let _target_guard = TestWindow(target_hwnd);
            let occluder_hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_NOACTIVATE,
                    PCWSTR(class_name.as_ptr()),
                    PCWSTR(occluder_title.as_ptr()),
                    WS_OVERLAPPEDWINDOW,
                    140,
                    140,
                    320,
                    240,
                    Some(target_hwnd),
                    None,
                    Some(hinst),
                    None,
                )
                .expect("create occluder test window")
            };
            let _occluder_guard = TestWindow(occluder_hwnd);

            let placement_attempted = unsafe {
                SetWindowLongPtrW(
                    target_hwnd,
                    GWLP_USERDATA,
                    Arc::as_ptr(&t_state_bg) as isize,
                );
                SetWindowLongPtrW(
                    occluder_hwnd,
                    GWLP_USERDATA,
                    Arc::as_ptr(&o_state_bg) as isize,
                );
                SetWindowPos(
                    target_hwnd,
                    Some(HWND_BOTTOM),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                ).expect("show target at bottom without activation");
                let predecessor = GetWindow(target_hwnd, GW_HWNDPREV)
                    .expect("read target predecessor before showing owned occluder");
                let placement_attempted = predecessor != occluder_hwnd;
                SetWindowPos(
                    occluder_hwnd,
                    placement_attempted.then_some(predecessor),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW
                        | if placement_attempted { Default::default() } else { SWP_NOZORDER },
                ).expect("show owned occluder immediately above target without activation");
                let _ = InvalidateRect(Some(target_hwnd), None, true);
                let _ = InvalidateRect(Some(occluder_hwnd), None, true);
                placement_attempted
            };

            let positioning = json!({
                "targetBottomPlacementAcknowledged": true,
                "occluderShowAcknowledged": true,
                "occluderPlacementAttempted": placement_attempted,
                "occluderPlacementAcknowledged": placement_attempted.then_some(true),
            }).as_object().unwrap().clone();
            let _ = tx.send((target_hwnd.0 as isize, occluder_hwnd.0 as isize, positioning));
            let mut msg = MSG::default();
            while !stop_bg.load(AtomicOrdering::Relaxed) {
                while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                    let _ = unsafe { TranslateMessage(&msg) };
                    unsafe { DispatchMessageW(&msg) };
                }
                thread::sleep(Duration::from_millis(5));
            }
        });
        let mut resources = LiveTestResources { stop, worker: Some(handle), files: Vec::new() };

        let (target_raw, occluder_raw, mut fixture) = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_ne!(target_raw, 0);
        assert_ne!(occluder_raw, 0);
        let target_hwnd = HWND(target_raw as *mut std::ffi::c_void);
        let occluder_hwnd = HWND(occluder_raw as *mut std::ffi::c_void);
        let target_hash = crate::providers::window::hash_handle_from_hwnd(target_hwnd);
        thread::sleep(Duration::from_millis(120));
        fixture.extend(occlusion_snapshot(target_hwnd, occluder_hwnd));
        let after_fixture = crate::providers::window::SessionSnapshot::capture();
        let input_after_fixture = last_input_tick();
        let fixture_observation = after_fixture.observation_since(before_fixture);
        eprintln!("[live-occlusion-fixture] {}", json!({
            "fixture": fixture,
            "foregroundBefore": before_fixture.foreground, "foregroundAfter": after_fixture.foreground,
            "cursorBefore": before_fixture.cursor, "cursorAfter": after_fixture.cursor,
            "foregroundPreserved": fixture_observation.foreground_preserved,
            "cursorPreserved": fixture_observation.cursor_preserved,
            "lastInputTickBefore": input_before_fixture, "lastInputTickAfter": input_after_fixture,
            "strictSessionAcceptancePerformed": false, "realApplicationAcceptancePerformed": false,
        }));
        assert_occlusion_snapshot(&fixture);

        // Acceptance Criterion 1: Occluded window capture returns target (GREEN), not occluder (RED).
        let tmp1 = resources.temp_image("accept-1");
        let occlusion_before_capture = occlusion_snapshot(target_hwnd, occluder_hwnd);
        let before_capture = crate::providers::window::SessionSnapshot::capture();
        let input_before = last_input_tick();
        let cap1_result = screenshot_capture_with_options(&target_hash, &tmp1, CaptureOptions::default());
        let after_capture = crate::providers::window::SessionSnapshot::capture();
        let input_after = last_input_tick();
        let occlusion_after_capture = occlusion_snapshot(target_hwnd, occluder_hwnd);
        let img1_result = read_original_png(&tmp1);
        eprintln!("[live-capture-evidence] phase=occluded {}",
            capture_record(&cap1_result, &img1_result, before_capture, after_capture, (input_before, input_after)));
        eprintln!("[live-occlusion-readback] {}", json!({
            "phase": "target-capture", "before": occlusion_before_capture, "after": occlusion_after_capture,
            "continuousOcclusionVerified": false, "realApplicationAcceptancePerformed": false,
        }));
        assert_occlusion_snapshot(&occlusion_before_capture);
        assert_occlusion_snapshot(&occlusion_after_capture);
        let cap1 = cap1_result.expect("occluded capture");
        assert_eq!(after_capture, before_capture,
            "session changed during occluded capture; last input ticks: {input_before:?} -> {input_after:?}");
        assert_eq!(cap1.get("ok"), Some(&json!(true)));
        assert_eq!(cap1.get("captureReliable"), Some(&json!(true)), "cap1={cap1:?}");
        assert_eq!(cap1.get("backgroundSafe"), Some(&json!(true)), "cap1={cap1:?}");
        assert_eq!(cap1.get("windowStateChanged"), Some(&json!(false)), "cap1={cap1:?}");
        assert_live_session_preserved(before_capture, &cap1);
        assert_live_capture_route(&cap1, true);
        assert_ne!(unsafe { GetForegroundWindow() }, target_hwnd);

        let img1 = img1_result.expect("decode original occluded PNG");
        let center_off = (((img1.height / 2) * img1.width + (img1.width / 2)) * 4) as usize;
        let (r1, g1, b1) = (img1.rgba[center_off], img1.rgba[center_off + 1], img1.rgba[center_off + 2]);
        assert!(
            g1 > 150 && r1 < 80 && b1 < 80,
            "expected GREEN occluded target pixel, got RGB=({r1},{g1},{b1}) via route={:?}",
            cap1.get("route")
        );

        // Frame changes are observations; independently check the intended click and target pixels.
        let runtime = Runtime::new(RuntimeEnv::new());
        let occlusion_before_click = occlusion_snapshot(target_hwnd, occluder_hwnd);
        let before_click = crate::providers::window::SessionSnapshot::capture();
        let observed_click = runtime.run_tool(
            "action.interact",
            &json!({
                "action": "click",
                "executionMode": "background",
                "windowHandleHash": target_hash,
                "coordSpace": "client",
                "x": 120,
                "y": 100,
                "verifyVisualChange": true,
                "verifyDelayMs": 100
            }),
        );
        let occlusion_after_click = occlusion_snapshot(target_hwnd, occluder_hwnd);
        eprintln!("[live-occlusion-readback] {}", json!({
            "phase": "background-click", "before": occlusion_before_click, "after": occlusion_after_click,
            "actionResult": observed_click, "continuousOcclusionVerified": false,
            "realApplicationAcceptancePerformed": false,
        }));
        assert_occlusion_snapshot(&occlusion_before_click);
        assert_occlusion_snapshot(&occlusion_after_click);
        assert_eq!(observed_click.get("ok"), Some(&json!(true)));
        assert_eq!(observed_click["data"]["dispatched"], json!(true));
        assert_eq!(observed_click["data"]["verified"], json!(false));
        assert_eq!(observed_click["data"]["visualChangeObserved"], json!(true));
        assert_live_session_preserved(before_click, observed_click["data"].as_object().unwrap());
        assert_ne!(unsafe { GetForegroundWindow() }, target_hwnd);
        assert_eq!(target_state.clicks.load(AtomicOrdering::SeqCst), 1);
        let before_frame = crate::providers::window::SessionSnapshot::capture();
        let input_before_frame = last_input_tick();
        let clicked_frame_result = crate::providers::screenshot::capture_window_rgba(&target_hash);
        let after_frame = crate::providers::window::SessionSnapshot::capture();
        let input_after_frame = last_input_tick();
        let occlusion_after_frame = occlusion_snapshot(target_hwnd, occluder_hwnd);
        let frame_observation = match &clicked_frame_result {
            Ok(frame) => json!({ "resultKind": "frame", "captureEvidence": frame.capture_evidence() }),
            Err(error) => json!({
                "resultKind": "provider_error", "code": error.code,
                "message": error.message, "captureEvidence": error.payload,
            }),
        };
        eprintln!("[live-occlusion-readback] {}", json!({
            "phase": "post-click-frame", "after": occlusion_after_frame,
            "frameObservation": frame_observation,
            "foregroundBefore": before_frame.foreground, "foregroundAfter": after_frame.foreground,
            "cursorBefore": before_frame.cursor, "cursorAfter": after_frame.cursor,
            "lastInputTickBefore": input_before_frame, "lastInputTickAfter": input_after_frame,
            "continuousOcclusionVerified": false,
            "realApplicationAcceptancePerformed": false,
        }));
        assert_occlusion_snapshot(&occlusion_after_frame);
        let clicked_frame = clicked_frame_result.expect("capture original post-click target frame");
        assert_eq!(after_frame, before_frame, "user session changed during post-click frame");
        assert_live_session_preserved(before_frame, &clicked_frame.capture_evidence());
        let center = (((clicked_frame.height / 2) * clicked_frame.width + clicked_frame.width / 2) * 4) as usize;
        assert!(clicked_frame.rgba[center + 2] > 150 && clicked_frame.rgba[center] < 80, "expected BLUE target after click");

        // Acceptance Criterion 4: Without verifyVisualChange, dispatched=true and verified=false.
        let before_click = crate::providers::window::SessionSnapshot::capture();
        let unverified_click = runtime.run_tool(
            "action.interact",
            &json!({
                "action": "click",
                "executionMode": "background",
                "windowHandleHash": target_hash,
                "coordSpace": "client",
                "x": 120,
                "y": 100
            }),
        );
        assert_eq!(unverified_click.get("ok"), Some(&json!(true)));
        assert_eq!(unverified_click["data"]["dispatched"], json!(true));
        assert_eq!(unverified_click["data"]["verified"], json!(false));
        assert_eq!(unverified_click["data"]["verificationMethod"], json!("none"));
        assert_live_session_preserved(before_click, unverified_click["data"].as_object().unwrap());
        thread::sleep(Duration::from_millis(50));
        assert_eq!(target_state.clicks.load(AtomicOrdering::SeqCst), 2);

        // Acceptance Criterion 2: Minimized window governance (report_only vs background_wake).
        let _ = unsafe { ShowWindow(target_hwnd, SW_SHOWMINNOACTIVE) };
        thread::sleep(Duration::from_millis(80));

        // A zero-delta message action must not restore a minimized window or
        // capture frames merely because a visual observation was requested.
        for strategy in ["report_only", "background_wake"] {
            let before_no_op = crate::providers::window::SessionSnapshot::capture();
            let no_op = runtime.run_tool("action.interact", &json!({
                "action": "scroll", "executionMode": "background",
                "windowHandleHash": target_hash, "coordSpace": "client", "x": 120, "y": 100,
                "deltaX": 0, "deltaY": 0, "minimizedStrategy": strategy,
                "verifyVisualChange": true
            }));
            assert_eq!(no_op["ok"], json!(true), "{no_op:?}");
            for section in ["data", "evidence"] {
                assert_eq!(no_op[section]["dispatched"], json!(false));
                assert_eq!(no_op[section]["dispatchPrimitiveAttempts"], json!(0));
                assert_eq!(no_op[section]["dispatchPrimitiveAcknowledgements"], json!(0));
                assert_eq!(no_op[section]["noOp"], json!(true));
                assert_eq!(no_op[section]["noOpReason"], json!("zero_scroll_delta"));
                assert_eq!(no_op[section]["minimizedWakeAttempted"], json!(false));
                assert_eq!(no_op[section]["windowStateChanged"], json!(false));
                assert_eq!(no_op[section]["windowMinimizedBefore"], json!(true));
                assert_eq!(no_op[section]["windowMinimizedAfter"], json!(true));
                assert_eq!(no_op[section]["cleanupPrimitiveAttempts"], json!(0));
                assert_eq!(no_op[section]["inputStateVerified"], json!(false));
                assert_eq!(no_op[section]["verification"]["status"], json!("not_performed"));
                assert_eq!(no_op[section]["verification"]["reason"], json!("action_not_dispatched"));
                assert_eq!(no_op[section]["visualChangeObserved"], json!(null));
                assert_eq!(no_op[section]["verified"], json!(false));
                assert!(no_op[section]["verification"].get("beforeCapture").is_none());
            }
            assert_live_session_preserved(before_no_op, no_op["data"].as_object().unwrap());
            assert!(unsafe { IsIconic(target_hwnd) }.as_bool(), "no-op must not restore target");
        }

        // Screen wheel overflow is known before wake/baseline; zero delta still remains a no-op.
        let before_range_check = crate::providers::window::SessionSnapshot::capture();
        let invalid_screen_scroll = runtime.run_tool("action.interact", &json!({
            "action": "scroll", "executionMode": "background", "windowHandleHash": target_hash,
            "coordSpace": "screen", "x": 40000, "y": -40000, "deltaY": -120,
            "minimizedStrategy": "background_wake", "verifyVisualChange": true,
        }));
        assert_eq!(invalid_screen_scroll["ok"], json!(false), "{invalid_screen_scroll:?}");
        assert_eq!(invalid_screen_scroll["error"]["code"], json!("validation_failed"));
        assert_eq!(invalid_screen_scroll["evidence"]["messagePoint"], json!({ "x": 40000, "y": -40000 }));
        assert_eq!(invalid_screen_scroll["evidence"]["messageCoordSpace"], json!("screen"));
        assert_eq!(invalid_screen_scroll["evidence"]["dispatchPrimitiveAttempts"], json!(0));
        assert_eq!(invalid_screen_scroll["evidence"]["minimizedWakeAttempted"], json!(false));
        assert_eq!(invalid_screen_scroll["evidence"]["windowStateChanged"], json!(false));
        assert!(invalid_screen_scroll["evidence"]["verification"].get("beforeCapture").is_none());
        assert_live_session_preserved(before_range_check, invalid_screen_scroll["evidence"].as_object().unwrap());
        assert!(unsafe { IsIconic(target_hwnd) }.as_bool());
        let before_delta_check = crate::providers::window::SessionSnapshot::capture();
        let invalid_delta = runtime.run_tool("action.interact", &json!({
            "action": "scroll", "executionMode": "background", "windowHandleHash": target_hash,
            "coordSpace": "client", "x": 10, "y": 20, "deltaX": 40000, "deltaY": -120,
            "minimizedStrategy": "background_wake", "verifyVisualChange": true,
        }));
        assert_eq!(invalid_delta["error"]["code"], "validation_failed", "{invalid_delta:?}");
        let ev = &invalid_delta["evidence"];
        assert_eq!(ev["degradedReason"], "message_wheel_delta_out_of_range");
        assert_eq!(ev["dispatchPrimitiveAttempts"], 0);
        assert_eq!(ev["dispatchPrimitiveAcknowledgements"], 0);
        assert_eq!(ev["windowMinimizedBefore"], true);
        assert_eq!(ev["windowMinimizedAfter"], true);
        assert_eq!(ev.get("visualChangeObserved"), Some(&serde_json::Value::Null));
        for key in ["minimizedWakeAttempted", "windowStateChanged", "captureAttempted", "dispatched", "verified"] {
            assert_eq!(ev[key], false, "{key}: {invalid_delta:?}");
        }
        assert_live_session_preserved(before_delta_check, ev.as_object().unwrap());
        assert!(unsafe { IsIconic(target_hwnd) }.as_bool());
        let out_of_range_no_op = runtime.run_tool("action.interact", &json!({
            "action": "scroll", "executionMode": "background", "windowHandleHash": target_hash,
            "coordSpace": "screen", "x": 40000, "y": -40000, "deltaX": 0, "deltaY": 0,
            "minimizedStrategy": "background_wake", "verifyVisualChange": true,
        }));
        assert_eq!(out_of_range_no_op["ok"], json!(true), "{out_of_range_no_op:?}");
        for section in ["data", "evidence"] {
            assert_eq!(out_of_range_no_op[section]["noOp"], json!(true));
            assert_eq!(out_of_range_no_op[section]["dispatchPrimitiveAttempts"], json!(0));
            assert_eq!(out_of_range_no_op[section]["dispatched"], json!(false));
            assert_eq!(out_of_range_no_op[section]["minimizedWakeAttempted"], json!(false));
            assert_eq!(out_of_range_no_op[section]["windowStateChanged"], json!(false));
            assert_eq!(out_of_range_no_op[section]["verification"]["status"], json!("not_performed"));
            assert!(out_of_range_no_op[section]["verification"].get("beforeCapture").is_none());
        }
        assert_live_session_preserved(before_range_check, out_of_range_no_op["data"].as_object().unwrap());
        assert!(unsafe { IsIconic(target_hwnd) }.as_bool());

        let tmp2 = resources.temp_image("accept-2");
        let before_report = crate::providers::window::SessionSnapshot::capture();
        let input_before_report = last_input_tick();
        let min_report_result = screenshot_capture_with_options(
            &target_hash,
            &tmp2,
            CaptureOptions {
                minimized_strategy: MinimizedStrategy::ReportOnly,
                capture_cursor: false,
            },
        );
        let after_report = crate::providers::window::SessionSnapshot::capture();
        let input_after_report = last_input_tick();
        let img2_result = read_original_png(&tmp2);
        eprintln!("[live-capture-evidence] phase=minimized-report-only {}",
            capture_record(&min_report_result, &img2_result, before_report, after_report, (input_before_report, input_after_report)));
        let min_report = min_report_result.expect("minimized report_only");
        assert_eq!(min_report.get("captureReliable"), Some(&json!(false)));
        assert_eq!(min_report.get("degradedReason"), Some(&json!("minimized_no_frame")));
        assert_eq!(min_report.get("windowStateChanged"), Some(&json!(false)));
        assert_live_session_preserved(before_report, &min_report);

        let before_blocked = crate::providers::window::SessionSnapshot::capture();
        let blocked_min_click = runtime.run_tool(
            "action.interact",
            &json!({
                "action": "click",
                "executionMode": "background",
                "windowHandleHash": target_hash,
                "coordSpace": "client",
                "x": 120,
                "y": 100,
                "minimizedStrategy": "report_only"
            }),
        );
        assert_eq!(blocked_min_click.get("ok"), Some(&json!(false)));
        assert_eq!(blocked_min_click["evidence"]["degradedReason"], json!("minimized_no_frame"));
        assert_eq!(blocked_min_click["evidence"]["windowStateChanged"], json!(false));
        assert_eq!(blocked_min_click["evidence"]["dispatched"], json!(false));
        assert_live_session_preserved(before_blocked, blocked_min_click["evidence"].as_object().unwrap());

        let before_blocked_scroll = crate::providers::window::SessionSnapshot::capture();
        let blocked_scroll = runtime.run_tool("action.interact", &json!({
            "action": "scroll", "executionMode": "background", "windowHandleHash": target_hash,
            "coordSpace": "client", "x": 120, "y": 100, "deltaX": -15, "deltaY": 120,
            "minimizedStrategy": "report_only", "verifyVisualChange": true,
        }));
        eprintln!("owned-minimized-scroll-rejection={}", json!({
            "error": blocked_scroll["error"], "evidence": blocked_scroll["evidence"],
        }));
        assert_eq!(blocked_scroll["ok"], false);
        let blocked = &blocked_scroll["evidence"];
        assert_eq!(blocked["degradedReason"], "minimized_no_frame");
        assert_eq!(blocked["deltaX"], -15);
        assert_eq!(blocked["deltaY"], 120);
        for key in ["windowMinimizedBefore", "windowMinimizedAfter"] {
            assert_eq!(blocked[key], true);
        }
        for key in ["dispatched", "partialDispatchPossible", "minimizedWakeAttempted",
            "windowStateChanged", "captureAttempted", "verified"] {
            assert_eq!(blocked[key], false, "{key}: {blocked:?}");
        }
        assert_eq!(blocked["dispatchPrimitiveAttempts"], 0);
        assert_eq!(blocked["dispatchPrimitiveAcknowledgements"], 0);
        assert_eq!(blocked["visualChangeObserved"], serde_json::Value::Null);
        assert_live_session_preserved(before_blocked_scroll, blocked.as_object().unwrap());
        assert!(unsafe { IsIconic(target_hwnd) }.as_bool(), "rejected scroll must leave the target minimized");

        let invalid_min_click = runtime.run_tool(
            "action.interact",
            &json!({
                "action": "click", "executionMode": "background",
                "windowHandleHash": target_hash, "minimizedStrategy": "background_wake"
            }),
        );
        assert_eq!(invalid_min_click["error"]["code"], json!("validation_failed"));
        assert_eq!(invalid_min_click["evidence"]["minimizedWakeAttempted"], json!(false));
        assert!(unsafe { IsIconic(target_hwnd) }.as_bool(), "invalid arguments must not wake the target");

        let tmp3 = resources.temp_image("accept-3");
        let before_wake = crate::providers::window::SessionSnapshot::capture();
        let input_before_wake = last_input_tick();
        let woken_cap_result = screenshot_capture_with_options(
            &target_hash,
            &tmp3,
            CaptureOptions {
                minimized_strategy: MinimizedStrategy::BackgroundWake,
                capture_cursor: false,
            },
        );
        let after_wake = crate::providers::window::SessionSnapshot::capture();
        let input_after_wake = last_input_tick();
        let img3_result = read_original_png(&tmp3);
        eprintln!("[live-capture-evidence] phase=minimized-background-wake {}",
            capture_record(&woken_cap_result, &img3_result, before_wake, after_wake, (input_before_wake, input_after_wake)));
        let woken_cap = woken_cap_result.expect("minimized background_wake");
        assert_eq!(woken_cap.get("ok"), Some(&json!(true)));
        assert_eq!(woken_cap.get("wokeFromMinimized"), Some(&json!(true)));
        assert_eq!(woken_cap.get("windowStateChanged"), Some(&json!(true)));
        assert_eq!(woken_cap.get("captureReliable"), Some(&json!(true)));
        assert_eq!(woken_cap.get("backgroundSafe"), Some(&json!(true)));
        assert_observed_wake_boundary(&woken_cap);
        assert_live_session_preserved(before_wake, &woken_cap);
        assert_live_capture_route(&woken_cap, true);
        assert_ne!(unsafe { GetForegroundWindow() }, target_hwnd);
        let img3 = img3_result.expect("decode original background-wake PNG");
        let c3 = (((img3.height / 2) * img3.width + (img3.width / 2)) * 4) as usize;
        let (r3, g3, b3) = (img3.rgba[c3], img3.rgba[c3 + 1], img3.rgba[c3 + 2]);
        assert!(
            g3 > 150 && r3 < 80 && b3 < 80,
            "expected GREEN target after background_wake, got RGB=({r3},{g3},{b3}) via route={:?}",
            woken_cap.get("route")
        );

        // Post-wake click observes GREEN -> BLUE; intended application state is checked independently.
        let before_click = crate::providers::window::SessionSnapshot::capture();
        let post_wake_click = runtime.run_tool(
            "action.interact",
            &json!({
                "action": "click",
                "executionMode": "background",
                "windowHandleHash": target_hash,
                "coordSpace": "client",
                "x": 120,
                "y": 100,
                "verifyVisualChange": true,
                "verifyDelayMs": 100
            }),
        );
        assert_eq!(post_wake_click.get("ok"), Some(&json!(true)));
        assert_eq!(post_wake_click["data"]["route"], json!("win32-bg-message"));
        assert_eq!(post_wake_click["data"]["dispatched"], json!(true));
        assert_eq!(post_wake_click["data"]["verified"], json!(false));
        assert_eq!(post_wake_click["data"]["visualChangeObserved"], json!(true));
        assert_live_session_preserved(before_click, post_wake_click["data"].as_object().unwrap());
        assert_eq!(target_state.clicks.load(AtomicOrdering::SeqCst), 3);
        assert_ne!(unsafe { GetForegroundWindow() }, target_hwnd);
        eprintln!(
            "[acceptance] occluded_route={:?} woke_route={:?} observed_click_route={:?} observed_click_capture_route={:?} foreground_preserved=true cursor_preserved=true intended_click_count=3",
            cap1.get("route"),
            woken_cap.get("route"),
            post_wake_click["data"]["route"],
            post_wake_click["data"]["verification"]["captureRoute"]
        );

        // A restore must remain reported when PNG output subsequently fails.
        let blocked_parent = resources.temp_image("accept-output-blocker");
        std::fs::write(&blocked_parent, []).unwrap();
        let _ = unsafe { ShowWindow(target_hwnd, SW_SHOWMINNOACTIVE) };
        thread::sleep(Duration::from_millis(80));
        let before_failed_capture = crate::providers::window::SessionSnapshot::capture();
        let input_before_failed = last_input_tick();
        let failed_path = blocked_parent.join("capture.png");
        let failed_result = screenshot_capture_with_options(
            &target_hash, &failed_path,
            CaptureOptions { minimized_strategy: MinimizedStrategy::BackgroundWake, capture_cursor: false },
        );
        let after_failed_capture = crate::providers::window::SessionSnapshot::capture();
        let input_after_failed = last_input_tick();
        let failed_image = read_original_png(&failed_path);
        eprintln!("[live-capture-evidence] phase=minimized-output-failure {}",
            capture_record(&failed_result, &failed_image, before_failed_capture, after_failed_capture, (input_before_failed, input_after_failed)));
        let failed_capture = failed_result.unwrap_err();
        assert_live_capture_route(&failed_capture.payload, false);
        assert_eq!(failed_capture.payload["captureReliable"], json!(false));
        assert_eq!(failed_capture.payload["windowStateChanged"], json!(true));
        assert_eq!(failed_capture.payload["wokeFromMinimized"], json!(true));
        assert_eq!(failed_capture.payload["captureStage"], json!("output_write"));
        assert_observed_wake_boundary(&failed_capture.payload);
        assert_live_session_preserved(before_failed_capture, &failed_capture.payload);
        assert!(!unsafe { IsIconic(target_hwnd) }.as_bool());
        let before_cleanup = crate::providers::window::SessionSnapshot::capture();
        let input_before_cleanup = last_input_tick();
        drop(resources);
        let after_cleanup = crate::providers::window::SessionSnapshot::capture();
        let input_after_cleanup = last_input_tick();
        let target_present_after_cleanup = unsafe { IsWindow(Some(target_hwnd)) }.as_bool();
        let occluder_present_after_cleanup = unsafe { IsWindow(Some(occluder_hwnd)) }.as_bool();
        let removed_occlusion = occlusion_snapshot(target_hwnd, occluder_hwnd);
        eprintln!("[live-matrix-cleanup-readback] {}", json!({
            "foregroundBeforeFixture": before_fixture.foreground,
            "cursorBeforeFixture": before_fixture.cursor,
            "lastInputTickBeforeFixture": input_before_fixture,
            "foregroundBeforeCleanup": before_cleanup.foreground,
            "cursorBeforeCleanup": before_cleanup.cursor,
            "lastInputTickBeforeCleanup": input_before_cleanup,
            "foregroundAfterCleanup": after_cleanup.foreground,
            "cursorAfterCleanup": after_cleanup.cursor,
            "lastInputTickAfterCleanup": input_after_cleanup,
            "targetPresentAfterCleanup": target_present_after_cleanup,
            "occluderPresentAfterCleanup": occluder_present_after_cleanup,
            "occlusionAfterCleanup": removed_occlusion,
            "observationScope": "owned-fixture-hwnd-and-session-endpoints-after-worker-join",
            "continuousSessionAcceptancePerformed": false,
            "realApplicationAcceptancePerformed": false,
            "resourceReleaseVerified": false,
        }));
        assert_eq!(after_cleanup, before_cleanup, "user session changed during matrix cleanup");
        assert!(!target_present_after_cleanup && !occluder_present_after_cleanup);
        assert_eq!(removed_occlusion["queryComplete"], json!(false));
        for key in [
            "targetRect", "occluderRect", "targetClientRect", "occluderClientRect",
            "targetContainedByOccluder", "targetClientCoveredByOccluderClient",
            "occluderOwnedByTarget", "occluderImmediatelyAboveTarget",
        ] {
            assert_eq!(removed_occlusion[key], json!(null), "{key}: {removed_occlusion:?}");
        }
        assert!(!removed_occlusion["queryErrors"].as_array().unwrap().is_empty());
    }
}
