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
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowInfo, GetWindowRect, WINDOWINFO};

    use super::{BASELINE_DPI, ScreenRect};

    static DPI_AWARENESS_INIT: OnceLock<&'static str> = OnceLock::new();

    /// Declare the native executable's process default once at startup.
    /// Embedded providers must scope their calling thread instead of changing their host.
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

    /// Retain the operation result even when explicit host-context restoration fails.
    /// `None` means entry failed and the operation was not called.
    pub(crate) fn with_per_monitor_v2_observed<T>(
        operation: impl FnOnce() -> T,
    ) -> Option<(T, bool)> {
        let scope = ThreadDpiScope::enter()?;
        let value = operation();
        Some((value, scope.restore()))
    }

    /// Read-only queries reject an unestablished/restored coordinate context.
    pub(crate) fn with_per_monitor_v2<T>(operation: impl FnOnce() -> T) -> Option<T> {
        let (value, restored) = with_per_monitor_v2_observed(operation)?;
        restored.then_some(value)
    }

    /// Query the effective DPI for `hwnd`, defaulting to 96 if unavailable.
    pub fn window_dpi(hwnd: HWND) -> u32 {
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        if dpi == 0 { BASELINE_DPI } else { dpi }
    }

    /// Query physical outer bounds without changing the host process default.
    pub fn window_rect_in_screen(hwnd: HWND) -> Option<ScreenRect> {
        with_per_monitor_v2(|| {
            let mut rect = RECT::default();
            unsafe { GetWindowRect(hwnd, &mut rect) }.ok()?;
            Some(ScreenRect::new(rect.left, rect.top, rect.right, rect.bottom))
        }).flatten()
    }

    /// Query the DWM extended frame bounds (true visible window bounds without invisible
    /// Windows 10/11 drop-shadow borders). Falls back to `GetWindowRect` if DWM fails.
    pub fn dwm_extended_frame_bounds(hwnd: HWND) -> Option<ScreenRect> {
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
        window_rect_in_screen(hwnd)
    }

    /// Query the window's client rectangle mapped into physical screen coordinates.
    pub fn client_rect_in_screen(hwnd: HWND) -> Option<ScreenRect> {
        with_per_monitor_v2(|| {
            // Mapping an already DPI-virtualized GetClientRect back into screen
            // space can round the final row/column twice for unaware targets.
            let mut info = WINDOWINFO {
                cbSize: std::mem::size_of::<WINDOWINFO>() as u32, ..Default::default()
            };
            unsafe { GetWindowInfo(hwnd, &mut info) }.ok()?;
            let client = info.rcClient;
            Some(ScreenRect::new(client.left, client.top, client.right, client.bottom))
        }).flatten()
    }

    /// Convert physical screen pixels to physical client pixels, not receiver-native units.
    pub fn screen_to_client_point(hwnd: HWND, screen_x: i32, screen_y: i32) -> Option<(i32, i32)> {
        with_per_monitor_v2(|| {
            let mut pt = POINT { x: screen_x, y: screen_y };
            unsafe { ScreenToClient(hwnd, &mut pt) }.as_bool().then_some((pt.x, pt.y))
        }).flatten()
    }

    /// Convert physical client pixels to physical screen pixels.
    pub fn client_to_screen_point(hwnd: HWND, client_x: i32, client_y: i32) -> Option<(i32, i32)> {
        with_per_monitor_v2(|| {
            let mut pt = POINT { x: client_x, y: client_y };
            unsafe { ClientToScreen(hwnd, &mut pt) }.as_bool().then_some((pt.x, pt.y))
        }).flatten()
    }

    #[cfg(test)]
    mod thread_context_tests {
        use super::*;
        use windows::Win32::UI::HiDpi::{
            AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT_UNAWARE, GetThreadDpiAwarenessContext,
            LogicalToPhysicalPointForPerMonitorDPI,
        };

        fn is_unaware() -> bool {
            unsafe {
                AreDpiAwarenessContextsEqual(
                    GetThreadDpiAwarenessContext(), DPI_AWARENESS_CONTEXT_UNAWARE,
                )
            }.as_bool()
        }

        struct PassiveCursorRead {
            foreground: Option<isize>,
            physical_api_coordinates: (i32, i32),
            logical_api_coordinates: (i32, i32),
            last_input_tick: Option<u32>,
            per_monitor_v2: bool,
        }

        impl PassiveCursorRead {
            fn evidence(&self) -> serde_json::Value {
                serde_json::json!({
                    "foreground": self.foreground,
                    "getPhysicalCursorPos": self.physical_api_coordinates,
                    "getCursorPos": self.logical_api_coordinates,
                    "lastInputTick": self.last_input_tick,
                    "perMonitorV2ContextVerified": self.per_monitor_v2,
                })
            }
        }

        fn read_passive_cursor() -> PassiveCursorRead {
            use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
            use windows::Win32::UI::WindowsAndMessaging::{
                GetCursorPos, GetForegroundWindow, GetPhysicalCursorPos,
            };

            let mut physical = POINT::default();
            unsafe { GetPhysicalCursorPos(&mut physical) }.unwrap();
            let mut logical = POINT::default();
            unsafe { GetCursorPos(&mut logical) }.unwrap();
            let foreground = unsafe { GetForegroundWindow() };
            let mut input = LASTINPUTINFO {
                cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, ..Default::default()
            };
            PassiveCursorRead {
                foreground: (!foreground.0.is_null()).then_some(foreground.0 as isize),
                physical_api_coordinates: (physical.x, physical.y),
                logical_api_coordinates: (logical.x, logical.y),
                last_input_tick: unsafe { GetLastInputInfo(&mut input) }.as_bool().then_some(input.dwTime),
                per_monitor_v2: unsafe {
                    AreDpiAwarenessContextsEqual(
                        GetThreadDpiAwarenessContext(), DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
                    )
                }.as_bool(),
            }
        }

        #[test]
        fn passive_cursor_probe_records_normalized_and_host_samples_without_injecting_input() {
            let previous = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_UNAWARE) };
            assert!(!previous.0.is_null());
            let host = ThreadDpiScope { previous, restore_pending: true };
            assert!(is_unaware());
            let mut samples = Vec::new();
            let mut normalized_points = Vec::new();
            for index in 0..16 {
                let (before, before_restore_acknowledged) =
                    with_per_monitor_v2_observed(read_passive_cursor).unwrap();
                let before_host_restored = is_unaware();
                let raw_host = read_passive_cursor();
                let raw_host_context_verified = is_unaware();
                let (after, after_restore_acknowledged) =
                    with_per_monitor_v2_observed(read_passive_cursor).unwrap();
                let after_host_restored = is_unaware();
                normalized_points.extend([before.physical_api_coordinates, after.physical_api_coordinates]);
                samples.push(serde_json::json!({
                    "index": index,
                    "normalizedBefore": before.evidence(), "hostRaw": raw_host.evidence(),
                    "normalizedAfter": after.evidence(),
                    "hostRawCoordinateUnits": "unverified_context_dependent_api_coordinates",
                    "normalizedCoordinateUnits": "physical_pixels",
                    "beforeRestoreAcknowledged": before_restore_acknowledged,
                    "beforeHostContextRestored": before_host_restored,
                    "rawHostContextVerified": raw_host_context_verified,
                    "afterRestoreAcknowledged": after_restore_acknowledged,
                    "afterHostContextRestored": after_host_restored,
                    "normalizedCursorPreserved": before.physical_api_coordinates == after.physical_api_coordinates,
                    "foregroundPreserved": before.foreground.zip(after.foreground).map(|(a,b)| a == b),
                    "lastInputTickChanged": before.last_input_tick.zip(after.last_input_tick).map(|(a,b)| a != b),
                    "hostRawDiffersFromNormalized": raw_host.physical_api_coordinates != before.physical_api_coordinates,
                }));
                assert!(before.per_monitor_v2 && after.per_monitor_v2,
                    "Normalized cursor context readback failed: {:?}", samples.last());
                assert!(before_restore_acknowledged && before_host_restored,
                    "Before-cursor host restoration failed: {:?}", samples.last());
                assert!(raw_host_context_verified && !raw_host.per_monitor_v2,
                    "Raw cursor host context readback failed: {:?}", samples.last());
                assert!(after_restore_acknowledged && after_host_restored,
                    "After-cursor host restoration failed: {:?}", samples.last());
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let host_restore_acknowledged = host.restore();
            let host_context_restored = unsafe {
                AreDpiAwarenessContextsEqual(GetThreadDpiAwarenessContext(), previous)
            }.as_bool();
            let normalized_point_changes = normalized_points.iter().zip(normalized_points.iter().skip(1))
                .filter(|(before, after)| before != after).count();
            let distinct_normalized_points: std::collections::BTreeSet<_> =
                normalized_points.iter().copied().collect();
            println!("passive-cursor-dpi-probe={}", serde_json::json!({
                "probeVersion": env!("CARGO_PKG_VERSION"), "sampleCount": samples.len(),
                "normalizedPointChangeCount": normalized_point_changes,
                "distinctNormalizedPoints": distinct_normalized_points,
                "hostRestoreAcknowledged": host_restore_acknowledged,
                "hostContextRestored": host_context_restored,
                "systemInputDispatched": false, "windowOperationsPerformed": false,
                "capturePerformed": false, "nativeUiaPerformed": false,
                "causeAttributionPerformed": false, "strictSessionAcceptancePerformed": false,
                "realApplicationAcceptancePerformed": false, "frameFreshnessVerified": false,
                "samples": samples,
            }));
            assert!(host_restore_acknowledged && host_context_restored);
            // Position/tick changes remain observations; this test verifies DPI readback,
            // not session preservation. Existing strict session assertions remain unchanged.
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

        #[test]
        fn geometry_queries_use_physical_pixels_for_mixed_dpi_hosts_and_targets() {
            use windows::Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, GetClientRect, WS_EX_NOACTIVATE, WS_OVERLAPPEDWINDOW,
            };
            use windows::core::w;

            struct Window(HWND);
            impl Drop for Window {
                fn drop(&mut self) {
                    let _ = unsafe { DestroyWindow(self.0) };
                }
            }
            for target_context in [
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, DPI_AWARENESS_CONTEXT_UNAWARE,
            ] {
                let previous = unsafe { SetThreadDpiAwarenessContext(target_context) };
                assert!(!previous.0.is_null());
                let target_scope = ThreadDpiScope { previous, restore_pending: true };
                // The fixture stays hidden and never activates or receives system input.
                let hwnd = unsafe {
                    CreateWindowExW(
                        WS_EX_NOACTIVATE, w!("STATIC"), w!("WCM hidden DPI geometry"),
                        WS_OVERLAPPEDWINDOW, 100, 100, 400, 300, None, None, None, None,
                    )
                }.unwrap();
                let _window = Window(hwnd);
                let mut native_rect = RECT::default();
                unsafe { GetClientRect(hwnd, &mut native_rect) }.unwrap();
                let project_native_client = |x, y| {
                    let mut point = POINT { x, y };
                    assert!(unsafe { ClientToScreen(hwnd, &mut point) }.as_bool());
                    assert!(unsafe {
                        LogicalToPhysicalPointForPerMonitorDPI(Some(hwnd), &mut point)
                    }.as_bool());
                    (point.x, point.y)
                };
                let origin = project_native_client(native_rect.left, native_rect.top);
                let corner = project_native_client(native_rect.right, native_rect.bottom);
                let expected_point = project_native_client(32, 48);
                let expected_client = (expected_point.0 - origin.0, expected_point.1 - origin.1);
                let expected_outer = with_per_monitor_v2(|| {
                    let mut rect = RECT::default();
                    unsafe { GetWindowRect(hwnd, &mut rect) }.unwrap();
                    ScreenRect::new(rect.left, rect.top, rect.right, rect.bottom)
                }).unwrap();
                let mut visible = RECT::default();
                let visible_query = unsafe {
                    DwmGetWindowAttribute(
                        hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, (&raw mut visible).cast(),
                        std::mem::size_of::<RECT>() as u32,
                    )
                };
                // DWM excludes invisible resize borders; it need not match the outer rectangle.
                let expected_visible = if visible_query.is_ok()
                    && visible.right > visible.left && visible.bottom > visible.top
                {
                    ScreenRect::new(visible.left, visible.top, visible.right, visible.bottom)
                } else {
                    expected_outer
                };
                assert!(target_scope.restore());

                for host_context in [
                    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, DPI_AWARENESS_CONTEXT_UNAWARE,
                ] {
                    let previous = unsafe { SetThreadDpiAwarenessContext(host_context) };
                    assert!(!previous.0.is_null());
                    let host_scope = ThreadDpiScope { previous, restore_pending: true };
                    assert_eq!(window_rect_in_screen(hwnd), Some(expected_outer));
                    assert_eq!(dwm_extended_frame_bounds(hwnd), Some(expected_visible));
                    assert_eq!(client_rect_in_screen(hwnd), Some(ScreenRect::new(
                        origin.0, origin.1, corner.0, corner.1,
                    )));
                    assert_eq!(screen_to_client_point(hwnd, expected_point.0, expected_point.1),
                        Some(expected_client));
                    assert_eq!(client_to_screen_point(hwnd, expected_client.0, expected_client.1),
                        Some(expected_point));
                    let invalid = HWND::default();
                    assert!(window_rect_in_screen(invalid).is_none());
                    assert!(client_rect_in_screen(invalid).is_none());
                    assert!(screen_to_client_point(invalid, 0, 0).is_none());
                    assert!(client_to_screen_point(invalid, 0, 0).is_none());
                    assert!(unsafe {
                        AreDpiAwarenessContextsEqual(GetThreadDpiAwarenessContext(), host_context)
                    }.as_bool());
                    eprintln!(
                        "DPI geometry fixture: target={target_context:?}, host={host_context:?}, \
                         targetDpi={}, physicalOuter={expected_outer:?}, physicalClient={expected_client:?}, \
                         physicalPoint={expected_point:?}, hostContextRestored=true; hidden=true; \
                         realApplicationAcceptancePerformed=false",
                        window_dpi(hwnd),
                    );
                    assert!(host_scope.restore());
                }
            }
        }
    }
}

#[cfg(windows)]
pub use imp::{
    client_rect_in_screen, client_to_screen_point, dwm_extended_frame_bounds,
    ensure_per_monitor_v2_dpi_awareness, screen_to_client_point, window_dpi, window_rect_in_screen,
};

#[cfg(windows)]
pub(crate) use imp::{with_per_monitor_v2, with_per_monitor_v2_observed};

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
