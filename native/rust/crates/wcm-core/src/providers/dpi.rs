//! Per-Monitor V2 DPI awareness and unified physical/client/DWM coordinate helpers.

use serde_json::json;

use crate::types::JsonObject;

/// Default Windows baseline DPI (100% scaling).
pub const BASELINE_DPI: u32 = 96;

/// Pure rectangle in physical screen coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScreenRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl ScreenRect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn width(self) -> u32 {
        (i64::from(self.right) - i64::from(self.left)).max(0) as u32
    }

    pub fn height(self) -> u32 {
        (i64::from(self.bottom) - i64::from(self.top)).max(0) as u32
    }

    pub fn is_empty(self) -> bool {
        self.width() == 0 || self.height() == 0
    }

    pub fn has_negative_origin(self) -> bool {
        self.left < 0 || self.top < 0
    }

    pub fn to_bounds_object(self) -> JsonObject {
        crate::providers::bounds_object(self.left, self.top, self.right, self.bottom)
    }
}

/// Compute the scale factor for a given DPI (96 -> 1.0, 144 -> 1.5, 192 -> 2.0).
pub fn dpi_scale(dpi: u32) -> f64 {
    let effective = if dpi == 0 { BASELINE_DPI } else { dpi };
    f64::from(effective) / f64::from(BASELINE_DPI)
}

/// Convert a logical (96-DPI) coordinate delta to physical pixels at `dpi`.
pub fn logical_to_physical(logical: f64, dpi: u32) -> i32 {
    (logical * dpi_scale(dpi)).round() as i32
}

/// Convert a physical pixel coordinate delta to logical (96-DPI) units at `dpi`.
pub fn physical_to_logical(physical: i32, dpi: u32) -> f64 {
    f64::from(physical) / dpi_scale(dpi)
}

/// Compute non-client / shadow border insets between `outer` (e.g. `GetWindowRect`)
/// and `inner` (e.g. `DWMWA_EXTENDED_FRAME_BOUNDS` or client rect).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FrameInsets {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

pub fn frame_insets(outer: ScreenRect, inner: ScreenRect) -> FrameInsets {
    FrameInsets {
        left: inner.left.saturating_sub(outer.left),
        top: inner.top.saturating_sub(outer.top),
        right: outer.right.saturating_sub(inner.right),
        bottom: outer.bottom.saturating_sub(inner.bottom),
    }
}

/// Convert a screen point `(screen_x, screen_y)` into coordinates relative to `client_rect`.
/// Returns `None` if the point lies outside `client_rect` or if `client_rect` is empty.
pub fn screen_point_to_client_checked(
    screen_x: i32,
    screen_y: i32,
    client_rect: ScreenRect,
) -> Option<(i32, i32)> {
    if client_rect.is_empty() {
        return None;
    }
    if screen_x < client_rect.left
        || screen_x >= client_rect.right
        || screen_y < client_rect.top
        || screen_y >= client_rect.bottom
    {
        return None;
    }
    Some((
        screen_x.saturating_sub(client_rect.left),
        screen_y.saturating_sub(client_rect.top),
    ))
}

/// Build a standardized DPI metadata object.
pub fn dpi_metadata(dpi: u32, awareness: &'static str) -> JsonObject {
    let effective = if dpi == 0 { BASELINE_DPI } else { dpi };
    let mut obj = JsonObject::new();
    obj.insert("dpi".to_string(), json!(effective));
    obj.insert("scale".to_string(), json!(dpi_scale(effective)));
    obj.insert("awareness".to_string(), json!(awareness));
    obj
}

#[cfg(windows)]
mod imp {
    use std::sync::OnceLock;

    use windows::Win32::Foundation::{HWND, POINT, RECT};
    use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
    use windows::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow,
        SetProcessDpiAwarenessContext, SetThreadDpiAwarenessContext,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, GetWindowRect};

    use super::{BASELINE_DPI, ScreenRect};

    static DPI_AWARENESS_INIT: OnceLock<&'static str> = OnceLock::new();

    /// Ensure the current process declares `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`.
    /// Safe to call repeatedly; executes once per process via `OnceLock`.
    pub fn ensure_per_monitor_v2_dpi_awareness() -> &'static str {
        DPI_AWARENESS_INIT.get_or_init(|| {
            let res = unsafe {
                SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            };
            if res.is_ok() {
                "per_monitor_v2"
            } else {
                // Already set by manifest or host process; still report non-fatal status.
                "host_inherited"
            }
        })
    }

    struct ThreadDpiScope {
        previous: DPI_AWARENESS_CONTEXT,
        restore_pending: bool,
    }

    impl ThreadDpiScope {
        fn enter() -> Option<Self> {
            let previous = unsafe {
                SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            };
            if previous.0.is_null() {
                None
            } else {
                Some(Self { previous, restore_pending: true })
            }
        }

        fn restore(mut self) -> bool {
            // A failed explicit restore must not trigger a silent second attempt in Drop.
            self.restore_pending = false;
            !unsafe { SetThreadDpiAwarenessContext(self.previous) }.0.is_null()
        }
    }

    impl Drop for ThreadDpiScope {
        fn drop(&mut self) {
            if self.restore_pending {
                let _ = unsafe { SetThreadDpiAwarenessContext(self.previous) };
            }
        }
    }

    pub(crate) fn with_per_monitor_v2<T>(operation: impl FnOnce() -> T) -> Option<T> {
        let scope = ThreadDpiScope::enter()?;
        let value = operation();
        scope.restore().then_some(value)
    }

    /// Query the effective DPI for `hwnd`, defaulting to 96 if unavailable.
    pub fn window_dpi(hwnd: HWND) -> u32 {
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        if dpi == 0 { BASELINE_DPI } else { dpi }
    }

    /// Query the DWM extended frame bounds (true visible window bounds without invisible
    /// Windows 10/11 drop-shadow borders). Falls back to `GetWindowRect` if DWM fails.
    pub fn dwm_extended_frame_bounds(hwnd: HWND) -> Option<ScreenRect> {
        let _ = ensure_per_monitor_v2_dpi_awareness();
        let mut rect = RECT::default();
        let hr = unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                (&raw mut rect).cast(),
                std::mem::size_of::<RECT>() as u32,
            )
        };
        if hr.is_ok() && (rect.right > rect.left) && (rect.bottom > rect.top) {
            return Some(ScreenRect::new(rect.left, rect.top, rect.right, rect.bottom));
        }
        let mut fallback = RECT::default();
        unsafe { GetWindowRect(hwnd, &mut fallback) }
            .ok()
            .map(|()| ScreenRect::new(fallback.left, fallback.top, fallback.right, fallback.bottom))
    }

    /// Query the window's client rectangle mapped into physical screen coordinates.
    pub fn client_rect_in_screen(hwnd: HWND) -> Option<ScreenRect> {
        let _ = ensure_per_monitor_v2_dpi_awareness();
        let mut client = RECT::default();
        unsafe { GetClientRect(hwnd, &mut client) }.ok()?;
        let mut tl = POINT {
            x: client.left,
            y: client.top,
        };
        let mut br = POINT {
            x: client.right,
            y: client.bottom,
        };
        if !unsafe { ClientToScreen(hwnd, &mut tl) }.as_bool() {
            return None;
        }
        if !unsafe { ClientToScreen(hwnd, &mut br) }.as_bool() {
            return None;
        }
        Some(ScreenRect::new(tl.x, tl.y, br.x, br.y))
    }

    /// Convert a physical screen point to client coordinates for `hwnd`.
    pub fn screen_to_client_point(hwnd: HWND, screen_x: i32, screen_y: i32) -> Option<(i32, i32)> {
        let mut pt = POINT {
            x: screen_x,
            y: screen_y,
        };
        if unsafe { ScreenToClient(hwnd, &mut pt) }.as_bool() {
            Some((pt.x, pt.y))
        } else {
            None
        }
    }

    /// Convert a client point for `hwnd` to physical screen coordinates.
    pub fn client_to_screen_point(hwnd: HWND, client_x: i32, client_y: i32) -> Option<(i32, i32)> {
        let mut pt = POINT {
            x: client_x,
            y: client_y,
        };
        if unsafe { ClientToScreen(hwnd, &mut pt) }.as_bool() {
            Some((pt.x, pt.y))
        } else {
            None
        }
    }

    #[cfg(test)]
    mod thread_context_tests {
        use super::*;
        use windows::Win32::UI::HiDpi::{
            AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT_UNAWARE, GetThreadDpiAwarenessContext,
        };

        fn is_unaware() -> bool {
            unsafe {
                AreDpiAwarenessContextsEqual(
                    GetThreadDpiAwarenessContext(), DPI_AWARENESS_CONTEXT_UNAWARE,
                )
            }.as_bool()
        }

        #[test]
        fn scoped_thread_dpi_restores_the_host_after_success_missing_value_and_unwind() {
            let previous = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_UNAWARE) };
            assert!(!previous.0.is_null());
            let host = ThreadDpiScope { previous, restore_pending: true };
            assert!(is_unaware());
            let sampled = with_per_monitor_v2(|| unsafe {
                AreDpiAwarenessContextsEqual(
                    GetThreadDpiAwarenessContext(), DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
                )
            }.as_bool());
            assert_eq!(sampled, Some(true));
            assert!(is_unaware());
            assert_eq!(with_per_monitor_v2(|| None::<()>).flatten(), None);
            assert!(is_unaware());
            let unwind = std::panic::catch_unwind(|| {
                with_per_monitor_v2::<()>(|| panic!("controlled DPI scope unwind"))
            });
            assert!(unwind.is_err());
            assert!(is_unaware());
            assert!(host.restore());
        }

        #[test]
        fn invalid_thread_dpi_restore_is_rejected_without_changing_the_host_context() {
            let before = unsafe { GetThreadDpiAwarenessContext() };
            let invalid = ThreadDpiScope {
                previous: DPI_AWARENESS_CONTEXT::default(), restore_pending: true,
            };
            assert!(!invalid.restore());
            assert!(unsafe {
                AreDpiAwarenessContextsEqual(GetThreadDpiAwarenessContext(), before)
            }.as_bool());
        }
    }
}

#[cfg(windows)]
pub use imp::{
    client_rect_in_screen, client_to_screen_point, dwm_extended_frame_bounds,
    ensure_per_monitor_v2_dpi_awareness, screen_to_client_point, window_dpi,
};

#[cfg(windows)]
pub(crate) use imp::with_per_monitor_v2;

#[cfg(not(windows))]
pub fn ensure_per_monitor_v2_dpi_awareness() -> &'static str {
    "unsupported"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpi_scale_and_conversions_handle_common_windows_scales() {
        assert!((dpi_scale(96) - 1.0).abs() < f64::EPSILON);
        assert!((dpi_scale(120) - 1.25).abs() < f64::EPSILON);
        assert!((dpi_scale(144) - 1.5).abs() < f64::EPSILON);
        assert!((dpi_scale(192) - 2.0).abs() < f64::EPSILON);
        assert!((dpi_scale(0) - 1.0).abs() < f64::EPSILON);

        assert_eq!(logical_to_physical(100.0, 144), 150);
        assert_eq!(logical_to_physical(-200.0, 192), -400);
        assert!((physical_to_logical(150, 144) - 100.0).abs() < 1e-9);
    }

    #[test]
    fn screen_rect_and_insets_handle_negative_multimonitor_coords() {
        let outer = ScreenRect::new(-1927, -200, -633, 887);
        let dwm = ScreenRect::new(-1920, -200, -640, 880);
        assert_eq!(dwm.width(), 1280);
        assert_eq!(dwm.height(), 1080);
        assert!(dwm.has_negative_origin());
        assert!(!dwm.is_empty());

        let insets = frame_insets(outer, dwm);
        assert_eq!(
            insets,
            FrameInsets {
                left: 7,
                top: 0,
                right: 7,
                bottom: 7,
            }
        );
    }

    #[test]
    fn screen_point_to_client_checked_validates_bounds_and_negative_origin() {
        let client = ScreenRect::new(-1920, 100, -920, 600);
        assert_eq!(
            screen_point_to_client_checked(-1920, 100, client),
            Some((0, 0))
        );
        assert_eq!(
            screen_point_to_client_checked(-1420, 350, client),
            Some((500, 250))
        );
        assert_eq!(screen_point_to_client_checked(-920, 350, client), None);
        assert_eq!(screen_point_to_client_checked(-1921, 100, client), None);
        assert_eq!(
            screen_point_to_client_checked(0, 0, ScreenRect::new(10, 10, 10, 10)),
            None
        );
    }

    #[cfg(windows)]
    #[test]
    fn ensure_per_monitor_v2_is_idempotent() {
        let first = ensure_per_monitor_v2_dpi_awareness();
        let second = ensure_per_monitor_v2_dpi_awareness();
        assert_eq!(first, second);
        assert!(first == "per_monitor_v2" || first == "host_inherited");
    }
}
