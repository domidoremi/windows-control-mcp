use std::sync::{Mutex, OnceLock};

use serde_json::json;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::HiDpi::{
    AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    DPI_AWARENESS_CONTEXT_UNAWARE, GetThreadDpiAwarenessContext, GetWindowDpiAwarenessContext,
    LogicalToPhysicalPointForPerMonitorDPI, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GA_ROOT, GetAncestor,
    MSG, PM_REMOVE, PeekMessageW,
    RegisterClassW, UnregisterClassW, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WNDCLASSW, WS_CHILD, WS_EX_NOACTIVATE, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};
use windows::core::PCWSTR;

use super::*;
use crate::providers::window::{SessionSnapshot, hash_handle_from_hwnd};
use crate::types::JsonObject;

const WM_MOUSEHOVER: u32 = 0x02A1;

#[derive(Debug)]
struct ReceivedPoint {
    receiver: isize,
    message: u32,
    native: (i32, i32),
    physical: Option<(i32, i32)>,
    receiver_context_matched: bool,
}

static POINTS: OnceLock<Mutex<Vec<ReceivedPoint>>> = OnceLock::new();

unsafe extern "system" fn receiver_proc(
    hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM,
) -> LRESULT {
    if matches!(message,
        WM_MOUSEMOVE | WM_MOUSEHOVER | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK
        | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MBUTTONDOWN | WM_MBUTTONUP
        | WM_MOUSEWHEEL | WM_MOUSEHWHEEL
    ) {
        let mut point = POINT {
            x: i32::from(lparam.0 as i16), y: i32::from((lparam.0 >> 16) as i16),
        };
        let native = (point.x, point.y);
        let mapped = matches!(message, WM_MOUSEWHEEL | WM_MOUSEHWHEEL)
            || unsafe { ClientToScreen(hwnd, &mut point) }.as_bool();
        // Drag endpoints may lie outside this child, but inside the same-awareness root.
        // The native conversion API only accepts points within its reference window.
        let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
        let physical = if mapped && unsafe {
            LogicalToPhysicalPointForPerMonitorDPI(Some(root), &mut point)
        }.as_bool() {
            Some((point.x, point.y))
        } else {
            None
        };
        let receiver_context_matched = unsafe {
            AreDpiAwarenessContextsEqual(
                GetThreadDpiAwarenessContext(), GetWindowDpiAwarenessContext(hwnd),
            )
        }.as_bool();
        if let Some(points) = POINTS.get() && let Ok(mut points) = points.lock() {
            points.push(ReceivedPoint {
                receiver: hwnd.0 as isize, message, native, physical, receiver_context_matched,
            });
        }
        // The fixture processes messages without default activation or system input.
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

struct HostDpi(DPI_AWARENESS_CONTEXT);
impl HostDpi {
    fn enter(context: DPI_AWARENESS_CONTEXT) -> Self {
        let previous = unsafe { SetThreadDpiAwarenessContext(context) };
        assert!(!previous.0.is_null());
        Self(previous)
    }
}
impl Drop for HostDpi {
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

struct WindowClass(Vec<u16>);
impl Drop for WindowClass {
    fn drop(&mut self) {
        let _ = unsafe { UnregisterClassW(PCWSTR(self.0.as_ptr()), None) };
    }
}

fn project_receiver_client(hwnd: HWND, x: i32, y: i32) -> (i32, i32) {
    let mut point = POINT { x, y };
    assert!(unsafe { ClientToScreen(hwnd, &mut point) }.as_bool());
    let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
    assert!(unsafe {
        AreDpiAwarenessContextsEqual(GetWindowDpiAwarenessContext(root), GetWindowDpiAwarenessContext(hwnd))
    }.as_bool());
    assert!(unsafe { LogicalToPhysicalPointForPerMonitorDPI(Some(root), &mut point) }.as_bool(),
        "nativeClient=({x},{y}), nativeScreen={point:?}, referenceRoot={root:?}");
    (point.x, point.y)
}

fn assert_host(context: DPI_AWARENESS_CONTEXT) {
    assert!(unsafe {
        AreDpiAwarenessContextsEqual(GetThreadDpiAwarenessContext(), context)
    }.as_bool());
}

fn check_received(
    action: &str, payload: JsonObject, receiver: HWND, expected: &[(i32, i32)],
) -> Vec<ReceivedPoint> {
    assert_eq!(payload["dispatched"], json!(true), "{action}: {payload:?}");
    assert_eq!(payload["verified"], json!(false));
    assert_eq!(payload["dpiContextRestored"], json!(true));
    assert_eq!(payload["messageSequenceCompleted"], json!(true));
    assert_eq!(payload["messageDpiAwareness"], json!("per_monitor_v2"));
    assert_eq!(payload["messageCoordinateUnits"], json!("physical_pixels"));
    assert_eq!(payload["dispatchPrimitiveAcknowledgements"], json!(expected.len()));
    let mut message = MSG::default();
    while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
        unsafe { DispatchMessageW(&message) };
    }
    let received = std::mem::take(&mut *POINTS.get().unwrap().lock().unwrap());
    assert_eq!(received.len(), expected.len(), "{action}: {received:?}");
    for (point, expected) in received.iter().zip(expected) {
        assert_eq!(point.receiver, receiver.0 as isize, "{action}: {point:?}");
        assert_eq!(point.physical, Some(*expected), "{action}: {point:?}");
        assert!(point.receiver_context_matched, "{action}: {point:?}");
    }
    received
}

#[test]
fn mixed_dpi_hosts_send_physical_pointer_drag_and_wheel_coordinates_to_native_receivers() {
    POINTS.get_or_init(|| Mutex::new(Vec::new())).lock().unwrap().clear();
    let class_name: Vec<u16> = format!("WcmDpiMessage_{}\0", crate::result::trace_id())
        .encode_utf16().collect();
    let class = WNDCLASSW {
        lpfnWndProc: Some(receiver_proc), lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };
    assert_ne!(unsafe { RegisterClassW(&class) }, 0);
    let class = WindowClass(class_name);
    for target_context in [
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, DPI_AWARENESS_CONTEXT_UNAWARE,
    ] {
        let creation = HostDpi::enter(target_context);
        let top = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE, PCWSTR(class.0.as_ptr()), PCWSTR::null(), WS_OVERLAPPEDWINDOW,
                100, 100, 400, 300, None, None, None, None,
            )
        }.unwrap();
        let _top = Window(top);
        let child = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE, PCWSTR(class.0.as_ptr()), PCWSTR::null(), WS_CHILD | WS_VISIBLE,
                20, 40, 60, 50, Some(top), None, None, None,
            )
        }.unwrap();
        let _child = Window(child);
        let top_origin = project_receiver_client(top, 0, 0);
        let child_origin = project_receiver_client(child, 0, 0);
        let from = project_receiver_client(child, 32, 16);
        let to = project_receiver_client(child, 80, 16);
        drop(creation);
        let hash = hash_handle_from_hwnd(top);
        for host_context in [
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, DPI_AWARENESS_CONTEXT_UNAWARE,
        ] {
            let _host = HostDpi::enter(host_context);
            let before = SessionSnapshot::capture();
            for space in [CoordSpace::Screen, CoordSpace::Client] {
                let (x, y) = if space == CoordSpace::Screen { from } else {
                    (from.0 - top_origin.0, from.1 - top_origin.1)
                };
                let resolved = resolve_child_target(top, x, y, space).unwrap();
                assert_eq!(resolved, (
                    child, from.0 - child_origin.0, from.1 - child_origin.1, from.0, from.1,
                ));
                for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
                    check_received("click",
                        bg_click_hwnd(top, &hash, x, y, space, button).unwrap(), child, &[from; 3]);
                    assert_host(host_context);
                }
                check_received("doubleClick",
                    bg_double_click_hwnd(top, &hash, x, y, space, MouseButton::Left).unwrap(),
                    child, &[from; 5]);
                assert_host(host_context);
                check_received("longPress",
                    bg_long_press_hwnd(top, &hash, x, y, space, MouseButton::Left, 10).unwrap(),
                    child, &[from; 3]);
                assert_host(host_context);
                check_received("hover", bg_hover_hwnd(top, &hash, x, y, space).unwrap(),
                    child, &[from; 2]);
                assert_host(host_context);
                let wheel = check_received("scroll",
                    bg_scroll_hwnd(top, &hash, x, y, space, 120, -120).unwrap(), child, &[from; 2]);
                assert_eq!(wheel[0].message, WM_MOUSEWHEEL);
                assert_eq!(wheel[1].message, WM_MOUSEHWHEEL);
                assert_host(host_context);
                let (to_x, to_y) = if space == CoordSpace::Screen { to } else {
                    (to.0 - top_origin.0, to.1 - top_origin.1)
                };
                let drag = bg_drag_hwnd(
                    top, &hash, x, y, to_x, to_y, space, MouseButton::Left, 0, 1,
                ).unwrap();
                assert_eq!(drag["resolvedChildHash"], json!(hash_handle_from_hwnd(child)));
                assert_eq!(drag["toClient"], json!({
                    "x": to.0 - child_origin.0, "y": to.1 - child_origin.1,
                }));
                check_received("drag", drag, child, &[from, from, to, to]);
                assert_host(host_context);
                eprintln!(
                    "DPI message fixture: target={target_context:?}, host={host_context:?}, \
                     inputSpace={space:?}, physicalFrom={from:?}, physicalTo={to:?}, \
                     receivedNativeWheel={:?}, expectedMessageCoordinateMatched=true; \
                     providerVerified=false; hidden=true; systemInput=false; \
                     realApplicationAcceptancePerformed=false; strictSessionAcceptancePerformed=false",
                    wheel[0].native,
                );
            }
            let after = SessionSnapshot::capture();
            eprintln!("DPI message session endpoints: before={before:?}, after={after:?}, \
                observation={:?}", after.observation_since(before));
            assert_host(host_context);
        }
    }
}
