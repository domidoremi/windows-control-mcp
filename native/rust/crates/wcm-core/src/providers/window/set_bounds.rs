//! One-shot physical outer-window geometry. Acknowledgement is not application readback.

use serde_json::{Value, json};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowInfo, GetWindowRect, IsIconic, IsWindowVisible, IsZoomed, SWP_NOACTIVATE,
    SWP_NOOWNERZORDER, SWP_NOZORDER, SetWindowPos, WINDOWINFO, WS_CHILD,
};

use super::{SessionSnapshot, TargetIdentity, visual_target_by_hash};
use crate::providers::{ProviderError, action_evidence, dpi};
use crate::types::JsonObject;

#[derive(Clone, Copy)]
struct BoundsSample {
    identity_matched: bool,
    eligible: bool,
    rect: Option<dpi::ScreenRect>,
}

fn request_rect(left: i32, top: i32, width: i32, height: i32) -> Option<dpi::ScreenRect> {
    if width <= 0 || height <= 0 {
        return None;
    }
    Some(dpi::ScreenRect::new(
        left,
        top,
        left.checked_add(width)?,
        top.checked_add(height)?,
    ))
}

fn rect_object(rect: dpi::ScreenRect) -> Value {
    // An observed foreign rectangle need not satisfy the request's positive-i32 size invariant.
    json!({ "left":rect.left, "top":rect.top, "right":rect.right, "bottom":rect.bottom,
        "width":i64::from(rect.right) - i64::from(rect.left),
        "height":i64::from(rect.bottom) - i64::from(rect.top) })
}

fn base_payload(hash: &str) -> JsonObject {
    json!({
        "ok":true, "provider":"windows-rust", "mode":"rust-win32",
        "action":"setBounds", "windowHandleHash":hash, "route":"win32-set-window-pos",
        "boundsCoordinateSpace":"physical_screen",
        "boundsKind":"get_window_rect_outer_including_invisible_resize_borders",
        "targetIdentityScope":"hwnd_thread_process", "targetIdentityMatched":null,
        "boundsSetAcknowledged":false, "boundsAlreadyMatched":false,
        "boundsChangeObserved":null, "boundsMatched":null, "boundsVerified":false,
        "boundsBefore":null, "boundsAfter":null, "requestedBounds":null,
        "dpiContextEstablished":false, "dpiContextRestored":null,
        "keyboardInput":false, "restoreApplied":false, "minimizedWakeAttempted":false,
        "backgroundSafe":false, "windowLayoutMayChange":true,
    })
    .as_object()
    .cloned()
    .unwrap()
}

fn reject(payload: &mut JsonObject, code: &str, message: impl Into<String>) -> ProviderError {
    let message = message.into();
    payload.insert("ok".into(), json!(false));
    payload.insert("code".into(), json!(code));
    payload.insert("message".into(), json!(message));
    payload.insert("degradedReason".into(), json!(code));
    ProviderError::new(code, message, payload.clone())
}

fn sample(hwnd: HWND, expected: TargetIdentity) -> BoundsSample {
    let identity_before = TargetIdentity::capture(hwnd) == Some(expected);
    if !identity_before {
        return BoundsSample {
            identity_matched: false,
            eligible: false,
            rect: None,
        };
    }
    let mut info = WINDOWINFO {
        cbSize: std::mem::size_of::<WINDOWINFO>() as u32,
        ..Default::default()
    };
    let eligible = unsafe { GetWindowInfo(hwnd, &mut info) }.is_ok()
        && !info.dwStyle.contains(WS_CHILD)
        && unsafe { IsWindowVisible(hwnd) }.as_bool()
        && !unsafe { IsIconic(hwnd) }.as_bool()
        && !unsafe { IsZoomed(hwnd) }.as_bool();
    let mut raw = RECT::default();
    let rect = unsafe { GetWindowRect(hwnd, &mut raw) }
        .is_ok()
        .then_some(dpi::ScreenRect::new(
            raw.left, raw.top, raw.right, raw.bottom,
        ));
    let identity_matched = TargetIdentity::capture(hwnd) == Some(expected);
    BoundsSample {
        identity_matched,
        eligible,
        rect: rect.filter(|_| identity_matched),
    }
}

fn run_set_bounds(
    payload: &mut JsonObject,
    requested: dpi::ScreenRect,
    progress: &mut action_evidence::DispatchProgress,
    mut read: impl FnMut() -> BoundsSample,
    set: impl FnOnce() -> Result<(), ProviderError>,
) -> Result<(), ProviderError> {
    let before = read();
    payload.insert(
        "targetIdentityMatched".into(),
        json!(before.identity_matched),
    );
    if !before.identity_matched {
        return Err(reject(
            payload,
            "target_not_found",
            "Window identity changed before geometry sampling.",
        ));
    }
    if !before.eligible {
        return Err(reject(
            payload,
            "intrusive_fallback_required",
            "window.setBounds requires a visible, non-minimized, non-maximized top-level window; it never restores a window.",
        ));
    }
    let Some(original) = before.rect else {
        return Err(reject(
            payload,
            "provider_unavailable",
            "GetWindowRect failed before dispatch.",
        ));
    };
    payload.insert("boundsBefore".into(), rect_object(original));
    let already = original == requested;
    let mut setter_error = None;
    let mut acknowledged = false;
    if !already {
        // Revalidate immediately before the only mutating API; these snapshots are not atomic.
        let pre_dispatch = read();
        payload.insert(
            "targetIdentityMatched".into(),
            json!(pre_dispatch.identity_matched),
        );
        if !pre_dispatch.identity_matched {
            payload.insert("boundsBefore".into(), Value::Null);
            return Err(reject(
                payload,
                "target_not_found",
                "Window identity changed before SetWindowPos.",
            ));
        }
        if !pre_dispatch.eligible {
            return Err(reject(
                payload,
                "intrusive_fallback_required",
                "Window state changed before SetWindowPos.",
            ));
        }
        match progress.call("SetWindowPos", true, set) {
            Ok(()) => acknowledged = true,
            Err(error) => setter_error = Some(error),
        }
    }
    // Even a no-op and a failed setter receive a separate, identity-bound readback.
    let after = read();
    payload.insert("boundsSetAcknowledged".into(), json!(acknowledged));
    payload.insert(
        "targetIdentityMatched".into(),
        json!(after.identity_matched),
    );
    if !after.identity_matched {
        payload.insert("boundsBefore".into(), Value::Null);
        return Err(reject(
            payload,
            "target_not_found",
            "Window identity changed during SetWindowPos or readback.",
        ));
    }
    if let Some(rect) = after.rect {
        payload.insert("boundsAfter".into(), rect_object(rect));
        payload.insert("boundsChangeObserved".into(), json!(rect != original));
        payload.insert(
            "boundsMatched".into(),
            json!(after.eligible && rect == requested),
        );
        payload.insert(
            "boundsAlreadyMatched".into(),
            json!(already && after.eligible && rect == requested),
        );
        payload.insert(
            "boundsVerified".into(),
            json!(acknowledged && after.eligible && rect == requested),
        );
    }
    if let Some(error) = setter_error {
        return Err(reject(payload, &error.code, error.message));
    }
    if payload["boundsMatched"] != true {
        return Err(reject(
            payload,
            "verification_failed",
            "Independent GetWindowRect readback did not match the requested bounds on an eligible original window.",
        ));
    }
    Ok(())
}

fn finish_dpi_scope(
    payload: &mut JsonObject,
    scoped: Option<(Result<(), ProviderError>, bool)>,
) -> Result<(), ProviderError> {
    let Some((operation, restored)) = scoped else {
        return Err(reject(
            payload,
            "provider_unavailable",
            "Could not establish Per-Monitor V2 thread DPI context; no bounds were dispatched.",
        ));
    };
    payload.insert("dpiContextRestored".into(), json!(restored));
    if !restored {
        payload.insert("boundsVerified".into(), json!(false));
        return Err(reject(
            payload,
            "provider_unavailable",
            "Could not restore the caller's thread DPI context after the bounds operation; dispatch progress is retained.",
        ));
    }
    operation
}

pub fn window_set_bounds(
    window_handle_hash: &str,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
) -> Result<JsonObject, ProviderError> {
    let before_session = SessionSnapshot::capture();
    let mut payload = base_payload(window_handle_hash);
    let mut progress = action_evidence::DispatchProgress::default();
    let mut result = (|| {
        let Some(requested) = request_rect(left, top, width, height) else {
            return Err(reject(
                &mut payload,
                "validation_failed",
                "width and height must be positive i32 values, and left + width and top + height must fit i32.",
            ));
        };
        payload.insert("requestedBounds".into(), rect_object(requested));
        let Some((hwnd, owner)) = visual_target_by_hash(window_handle_hash) else {
            return Err(reject(
                &mut payload,
                "target_not_found",
                "windowHandleHash did not match a current visible top-level window.",
            ));
        };
        let scoped = dpi::with_per_monitor_v2_observed(|| {
            payload.insert("dpiContextEstablished".into(), json!(true));
            run_set_bounds(
                &mut payload,
                requested,
                &mut progress,
                || sample(hwnd, owner),
                || {
                    unsafe {
                        SetWindowPos(
                            hwnd,
                            None,
                            left,
                            top,
                            width,
                            height,
                            SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER,
                        )
                    }
                    .map_err(|error| {
                        ProviderError::unavailable(format!("SetWindowPos failed: {error}"))
                    })
                },
            )
        });
        finish_dpi_scope(&mut payload, scoped)
    })();
    let acknowledged = payload.get("boundsSetAcknowledged") == Some(&json!(true));
    progress.attach(&mut payload, acknowledged, "get_window_rect_readback");
    payload.insert("verified".into(), payload["boundsVerified"].clone());
    let observation = SessionSnapshot::capture().observation_since(before_session);
    // Layout deliberately changes; endpoint session preservation does not establish a background-safe route.
    observation.attach(&mut payload, false);
    payload.insert(
        "foregroundChanged".into(),
        json!(observation.foreground_preserved.map(|value| !value)),
    );
    payload.insert(
        "pointerMoved".into(),
        json!(observation.cursor_preserved.map(|value| !value)),
    );
    if let Err(error) = &mut result {
        error.payload = payload;
        return Err(error.clone());
    }
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const ORIGINAL: dpi::ScreenRect = dpi::ScreenRect::new(0, 0, 200, 150);
    const REQUEST: dpi::ScreenRect = dpi::ScreenRect::new(-100, 40, 700, 640);

    fn valid(rect: dpi::ScreenRect) -> BoundsSample {
        BoundsSample {
            identity_matched: true,
            eligible: true,
            rect: Some(rect),
        }
    }

    #[test]
    fn bounds_request_checks_size_and_coordinate_overflow_without_clamping() {
        assert_eq!(request_rect(-100, 40, 800, 600), Some(REQUEST));
        for args in [
            (0, 0, 0, 1),
            (0, 0, 1, -1),
            (i32::MAX, 0, 1, 1),
            (0, i32::MAX, 1, 1),
        ] {
            assert_eq!(request_rect(args.0, args.1, args.2, args.3), None);
        }
        assert_eq!(
            request_rect(i32::MIN, i32::MIN, 1, 1).unwrap().left,
            i32::MIN
        );
    }

    #[test]
    fn bounds_noop_rereads_and_does_not_claim_dispatch_verification() {
        for final_rect in [REQUEST, ORIGINAL] {
            let reads = Cell::new(0);
            let mut payload = base_payload("fixture");
            let mut progress = action_evidence::DispatchProgress::default();
            let outcome = run_set_bounds(
                &mut payload,
                REQUEST,
                &mut progress,
                || {
                    reads.set(reads.get() + 1);
                    valid(if reads.get() == 1 {
                        REQUEST
                    } else {
                        final_rect
                    })
                },
                || panic!("no-op must not dispatch"),
            );
            progress.attach(&mut payload, false, "get_window_rect_readback");
            assert_eq!(reads.get(), 2);
            assert_eq!(outcome.is_ok(), final_rect == REQUEST);
            assert_eq!(payload["boundsAlreadyMatched"], final_rect == REQUEST);
            assert_eq!(payload["boundsVerified"], false);
            assert_eq!(payload["dispatched"], false);
        }
    }

    #[test]
    fn bounds_acknowledgement_is_independent_of_exact_readback_and_failure() {
        for ack in [true, false] {
            for matches in [true, false] {
                let reads = Cell::new(0);
                let sets = Cell::new(0);
                let mut payload = base_payload("fixture");
                let mut progress = action_evidence::DispatchProgress::default();
                let outcome = run_set_bounds(
                    &mut payload,
                    REQUEST,
                    &mut progress,
                    || {
                        reads.set(reads.get() + 1);
                        valid(if reads.get() == 3 && matches {
                            REQUEST
                        } else {
                            ORIGINAL
                        })
                    },
                    || {
                        sets.set(sets.get() + 1);
                        if ack {
                            Ok(())
                        } else {
                            Err(ProviderError::unavailable("controlled setter failure"))
                        }
                    },
                );
                progress.attach(&mut payload, ack, "get_window_rect_readback");
                assert_eq!((reads.get(), sets.get()), (3, 1));
                assert_eq!(outcome.is_ok(), ack && matches);
                assert_eq!(payload["boundsSetAcknowledged"], ack);
                assert_eq!(payload["boundsVerified"], ack && matches);
                assert_eq!(payload["boundsMatched"], matches);
                assert_eq!(
                    payload["dispatched"],
                    if ack { json!(true) } else { Value::Null }
                );
            }
        }
    }

    #[test]
    fn bounds_identity_and_eligibility_gate_dispatch_and_revoke_readback() {
        for bad_read in 1..=3 {
            for identity_loss in [true, false] {
                let reads = Cell::new(0);
                let sets = Cell::new(0);
                let mut payload = base_payload("fixture");
                let mut progress = action_evidence::DispatchProgress::default();
                let outcome = run_set_bounds(
                    &mut payload,
                    REQUEST,
                    &mut progress,
                    || {
                        reads.set(reads.get() + 1);
                        let mut value = valid(if reads.get() == 3 { REQUEST } else { ORIGINAL });
                        if reads.get() == bad_read {
                            if identity_loss {
                                value.identity_matched = false;
                            } else {
                                value.eligible = false;
                            }
                        }
                        value
                    },
                    || {
                        sets.set(sets.get() + 1);
                        Ok(())
                    },
                );
                progress.attach(&mut payload, sets.get() == 1, "get_window_rect_readback");
                assert!(outcome.is_err());
                assert_eq!(sets.get(), u32::from(bad_read == 3));
                assert_eq!(payload["boundsVerified"], false);
                assert_eq!(payload["dispatched"], bad_read == 3);
                if identity_loss {
                    assert!(payload["boundsMatched"].is_null());
                    assert!(payload["boundsAfter"].is_null());
                }
            }
        }
    }

    #[test]
    fn bounds_dpi_entry_failure_is_undispatched_and_restore_failure_keeps_dispatch_progress() {
        let mut entry = base_payload("fixture");
        assert!(finish_dpi_scope(&mut entry, None).is_err());
        action_evidence::DispatchProgress::default().attach(
            &mut entry,
            false,
            "get_window_rect_readback",
        );
        assert_eq!(entry["dispatched"], false);
        assert_eq!(entry["dpiContextEstablished"], false);
        assert!(entry["dpiContextRestored"].is_null());

        let reads = Cell::new(0);
        let mut restored = base_payload("fixture");
        let mut progress = action_evidence::DispatchProgress::default();
        run_set_bounds(
            &mut restored,
            REQUEST,
            &mut progress,
            || {
                reads.set(reads.get() + 1);
                valid(if reads.get() == 3 { REQUEST } else { ORIGINAL })
            },
            || Ok(()),
        )
        .unwrap();
        assert_eq!(restored["boundsVerified"], true);
        assert!(finish_dpi_scope(&mut restored, Some((Ok(()), false))).is_err());
        progress.attach(&mut restored, true, "get_window_rect_readback");
        assert_eq!(restored["boundsVerified"], false);
        assert_eq!(restored["boundsSetAcknowledged"], true);
        assert_eq!(restored["boundsMatched"], true);
        assert_eq!(restored["dispatched"], true);
        assert_eq!(restored["dpiContextRestored"], false);
    }

    #[test]
    fn bounds_owned_non_input_desktop_has_exact_geometry_readback_and_no_activation_or_z_order_change()
     {
        const FIXTURE_ENV: &str = "WCM_WINDOW_BOUNDS_NATIVE_FIXTURE";
        if std::env::var_os(FIXTURE_ENV).as_deref() != Some(std::ffi::OsStr::new("1")) {
            // UIA initializes process-global native state in other tests. Keep
            // this fixture's HWND lifetime independent, including DestroyWindow.
            let before = SessionSnapshot::capture();
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "providers::window::set_bounds::tests::bounds_owned_non_input_desktop_has_exact_geometry_readback_and_no_activation_or_z_order_change",
                    "--test-threads=1", "--nocapture"])
                .env(FIXTURE_ENV, "1")
                .stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped())
                .spawn().unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            let completed = loop {
                if child.try_wait().unwrap().is_some() {
                    break true;
                }
                if std::time::Instant::now() >= deadline {
                    child.kill().unwrap();
                    break false;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            };
            let output = child.wait_with_output().unwrap();
            assert!(
                completed && output.status.success(),
                "owned bounds child: {:?}\n{}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                String::from_utf8_lossy(&output.stderr).contains("window-bounds-owned-acceptance=")
            );
            let observation = SessionSnapshot::capture().observation_since(before);
            assert_eq!(observation.foreground_preserved, Some(true));
            assert_eq!(observation.cursor_preserved, Some(true));
            return;
        }
        use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
        use windows::Win32::System::StationsAndDesktops::{
            CloseDesktop, CreateDesktopW, DESKTOP_CONTROL_FLAGS, DESKTOP_CREATEWINDOW,
            DESKTOP_ENUMERATE, DESKTOP_READOBJECTS, DESKTOP_WRITEOBJECTS, HDESK, SetThreadDesktop,
        };
        use windows::Win32::UI::HiDpi::{
            AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT_UNAWARE,
            GetThreadDpiAwarenessContext, SetThreadDpiAwarenessContext,
        };
        use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, GW_HWNDNEXT, GW_HWNDPREV, GWL_EXSTYLE,
            GWLP_USERDATA, GetWindow, GetWindowLongPtrW, IsWindow, RegisterClassW, SW_HIDE,
            SW_SHOWMAXIMIZED, SW_SHOWMINNOACTIVE, SW_SHOWNOACTIVATE, SWP_NOSIZE, SetWindowLongPtrW,
            ShowWindow, UnregisterClassW, WINDOWPOS, WM_WINDOWPOSCHANGING, WNDCLASSW,
            WS_EX_NOACTIVATE, WS_OVERLAPPEDWINDOW,
        };
        use windows::core::PCWSTR;

        #[derive(Default)]
        struct State {
            calls: Cell<usize>,
            cap_width: Cell<bool>,
        }
        unsafe extern "system" fn proc(
            hwnd: HWND,
            message: u32,
            wp: WPARAM,
            lp: LPARAM,
        ) -> LRESULT {
            if message == WM_WINDOWPOSCHANGING {
                let state = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const State;
                if let Some(state) = unsafe { state.as_ref() } {
                    state.calls.set(state.calls.get() + 1);
                    let position = unsafe { &mut *(lp.0 as *mut WINDOWPOS) };
                    if state.cap_width.get() && !position.flags.contains(SWP_NOSIZE) {
                        position.cx = position.cx.min(800);
                    }
                }
            }
            unsafe { DefWindowProcW(hwnd, message, wp, lp) }
        }
        struct Desktop(HDESK);
        impl Drop for Desktop {
            fn drop(&mut self) {
                unsafe { CloseDesktop(self.0) }.unwrap();
            }
        }
        struct Windows {
            class: Vec<u16>,
            handles: Vec<HWND>,
        }
        impl Drop for Windows {
            fn drop(&mut self) {
                for hwnd in self.handles.drain(..).rev() {
                    unsafe { DestroyWindow(hwnd) }.unwrap();
                    assert!(!unsafe { IsWindow(Some(hwnd)) }.as_bool());
                }
                unsafe { UnregisterClassW(PCWSTR(self.class.as_ptr()), None) }.unwrap();
            }
        }
        let session_before = SessionSnapshot::capture();
        let desktop = Desktop(HDESK(
            std::thread::spawn(|| {
                let name: Vec<u16> = format!("WcmBounds-{}\0", crate::trace_id())
                    .encode_utf16()
                    .collect();
                unsafe {
                    CreateDesktopW(
                        PCWSTR(name.as_ptr()),
                        PCWSTR::null(),
                        None,
                        DESKTOP_CONTROL_FLAGS(0),
                        DESKTOP_CREATEWINDOW.0
                            | DESKTOP_ENUMERATE.0
                            | DESKTOP_READOBJECTS.0
                            | DESKTOP_WRITEOBJECTS.0,
                        None,
                    )
                }
                .unwrap()
                .0 as isize
            })
            .join()
            .unwrap() as *mut _,
        ));
        let raw = desktop.0.0 as isize;
        let result = std::thread::spawn(move || {
            unsafe { SetThreadDesktop(HDESK(raw as *mut _)) }.unwrap();
            let original_dpi = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_UNAWARE) };
            assert!(!original_dpi.0.is_null());
            let scoped = dpi::with_per_monitor_v2_observed(|| {
                let state = Box::<State>::default();
                let mut owned = Windows {
                    class: format!("WcmBoundsClass-{}\0", crate::trace_id()).encode_utf16().collect(),
                    handles: Vec::new(),
                };
                let class = WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: PCWSTR(owned.class.as_ptr()), ..Default::default() };
                assert_ne!(unsafe { RegisterClassW(&class) }, 0);
                let title: Vec<u16> = "WCM owned bounds fixture\0".encode_utf16().collect();
                for _ in 0..2 {
                    let hwnd = unsafe { CreateWindowExW(WS_EX_NOACTIVATE, PCWSTR(owned.class.as_ptr()),
                        PCWSTR(title.as_ptr()), WS_OVERLAPPEDWINDOW, 50, 60, 300, 250, None, None, None, None) }.unwrap();
                    owned.handles.push(hwnd);
                    let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
                }
                let hwnd = owned.handles[1];
                unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&*state as *const State) as isize) };
                let hash = crate::providers::hash_handle(hwnd.0 as isize);
                let neighbors = || (unsafe { GetWindow(hwnd, GW_HWNDPREV) }.ok(), unsafe { GetWindow(hwnd, GW_HWNDNEXT) }.ok());
                let z_before = neighbors();
                let style_before = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
                let focus_before = unsafe { GetFocus() };
                let moved = window_set_bounds(&hash, -100, 40, 500, 350).unwrap();
                assert_eq!(moved["boundsSetAcknowledged"], true);
                assert_eq!(moved["boundsVerified"], true);
                assert_eq!(moved["dispatched"], true);
                let mut native = RECT::default();
                unsafe { GetWindowRect(hwnd, &mut native) }.unwrap();
                assert_eq!((native.left, native.top, native.right, native.bottom), (-100, 40, 400, 390));
                assert_eq!(neighbors(), z_before);
                assert_eq!(unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) }, style_before);
                assert_eq!(unsafe { GetFocus() }, focus_before);
                state.calls.set(0);
                let noop = window_set_bounds(&hash, -100, 40, 500, 350).unwrap();
                assert_eq!(noop["boundsAlreadyMatched"], true);
                assert_eq!(noop["boundsVerified"], false);
                assert_eq!(noop["dispatched"], false);
                assert_eq!(state.calls.get(), 0);
                state.cap_width.set(true);
                let constrained = window_set_bounds(&hash, -100, 40, 1000, 350).unwrap_err();
                assert_eq!(constrained.code, "verification_failed");
                assert_eq!(constrained.payload["boundsSetAcknowledged"], true);
                assert_eq!(constrained.payload["boundsMatched"], false);
                unsafe { GetWindowRect(hwnd, &mut native) }.unwrap();
                assert_eq!(native.right - native.left, 800);
                assert_eq!(state.calls.get(), 1);
                for show in [SW_SHOWMINNOACTIVE, SW_SHOWMAXIMIZED] {
                    let _ = unsafe { ShowWindow(hwnd, show) };
                    state.calls.set(0);
                    let rejected = window_set_bounds(&hash, 50, 60, 500, 350).unwrap_err();
                    assert_eq!(rejected.code, "intrusive_fallback_required");
                    assert_eq!(rejected.payload["dispatched"], false);
                    assert_eq!(state.calls.get(), 0);
                }
                let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
                assert_eq!(window_set_bounds(&hash, 0, 0, 100, 100).unwrap_err().code, "target_not_found");
                drop(owned);
                json!({ "nativeExactBoundsVerified":true, "constrainedWidthIndependentlyVerified":true,
                    "zNeighborsPreserved":true, "extendedStylesPreserved":true, "threadFocusPreserved":true,
                    "noopSetCalls":0, "minimizedAndMaximizedSetCalls":0, "ownedWindowsDestroyed":true })
            }).unwrap();
            assert!(scoped.1);
            assert!(unsafe { AreDpiAwarenessContextsEqual(GetThreadDpiAwarenessContext(), DPI_AWARENESS_CONTEXT_UNAWARE) }.as_bool());
            assert!(!unsafe { SetThreadDpiAwarenessContext(original_dpi) }.0.is_null());
            scoped.0
        }).join();
        drop(desktop);
        let observation = SessionSnapshot::capture().observation_since(session_before);
        assert_eq!(observation.foreground_preserved, Some(true));
        assert_eq!(observation.cursor_preserved, Some(true));
        eprintln!("window-bounds-owned-acceptance={}", result.unwrap());
    }
}
