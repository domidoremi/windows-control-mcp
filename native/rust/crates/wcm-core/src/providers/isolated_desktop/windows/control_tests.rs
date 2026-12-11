use super::*;

const CONTROL_TITLE: &str = "Wcm isolated native control ready";
const CLICKED_TITLE: &str = "Wcm isolated native control clicked";
const CONTROL_FIXTURE: &str =
    "providers::isolated_desktop::windows::tests::control::isolated_control_fixture";

#[test]
fn owned_desktop_native_capture_and_semantic_probe() {
    use windows::Win32::System::StationsAndDesktops::SetThreadDesktop;

    let before = SessionSnapshot::capture();
    let mut native =
        NativeSession::create(&format!("isolated:{}", crate::trace_id()), 60_000, 512).unwrap();
    native.verify_desktop().unwrap();
    let executable = std::env::current_exe().unwrap();
    let launched = native
        .launch(
            &executable.to_string_lossy(),
            &[
                "--exact".to_string(),
                CONTROL_FIXTURE.to_string(),
                "--nocapture".to_string(),
                "--test-threads=1".to_string(),
            ],
            None,
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    let target = loop {
        let observed = native.windows().unwrap();
        if let Some(window) = observed
            .windows
            .iter()
            .find(|window| window["title"] == json!(CONTROL_TITLE))
        {
            break window.clone();
        }
        assert!(
            Instant::now() < deadline,
            "owned native control fixture was not observed: {:?}",
            observed.errors
        );
        thread::sleep(Duration::from_millis(20));
    };
    let hash = target["windowHandleHash"].as_str().unwrap().to_string();
    let raw = native.desktop.unwrap().0 as isize;
    let expected_desktop = native.desktop_name.clone();
    let worker = thread::Builder::new()
        .name("wcm-owned-control-probe".to_string())
        .spawn(move || -> Result<JsonObject, ProviderError> {
            // Only this fresh, windowless test thread attaches. It never
            // switches the input desktop or changes the provider's caller.
            unsafe { SetThreadDesktop(HDESK(raw as *mut _)) }
                .map_err(|err| native_error("SetThreadDesktop(control-probe)", err))?;
            let desktop = thread_desktop_name(unsafe { GetCurrentThreadId() })?;
            if desktop != expected_desktop {
                return Err(ProviderError::new(
                    "verification_failed",
                    "Probe thread did not observe its owned desktop.",
                    JsonObject::new(),
                ));
            }
            let first = crate::providers::screenshot::capture_window_rgba(&hash)?;
            let query = json!({
                "windowHandleHash": hash, "controlType": "Button", "name": "Commit marker"
            });
            let found = crate::providers::uia::uia_find(query.as_object().unwrap(), 1_000)?;
            let button = found["target"].as_object().ok_or_else(|| {
                ProviderError::unavailable("Controlled UIA query did not return a target.")
            })?;
            let invoked = crate::providers::uia::uia_invoke(button, 1_000)?;
            let hwnd = crate::providers::window::find_window_by_hash(&hash)
                .ok_or_else(|| ProviderError::unavailable("Controlled window disappeared."))?;
            let deadline = Instant::now() + Duration::from_secs(2);
            let title = loop {
                let title = crate::providers::window::window_title(hwnd);
                if title == CLICKED_TITLE || Instant::now() >= deadline {
                    break title;
                }
                thread::sleep(Duration::from_millis(20));
            };
            let second = crate::providers::screenshot::capture_window_rgba(&hash)?;
            let first_marker = first
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|pixel| pixel[0] > 200 && pixel[1] < 80 && pixel[2] < 80)
                .count();
            let second_marker = second
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|pixel| pixel[1] > 200 && pixel[0] < 80 && pixel[2] < 80)
                .count();
            Ok(json!({
                "workerDesktopVerified": true,
                "captureBefore": first.capture_evidence(),
                "captureAfter": second.capture_evidence(),
                "beforeMarkerPixels": first_marker,
                "afterMarkerPixels": second_marker,
                "invoke": invoked,
                "expectedTitleObserved": title == CLICKED_TITLE,
                "visualChangeObserved": first.rgba != second.rgba,
                "expectedMarkerResultVerified": first_marker > 32 && second_marker > 32
                    && title == CLICKED_TITLE,
                "verificationScope": "synthetic-native-button-title-and-marker",
                "productionIsolatedProxyExercised": false,
                "strictSessionAcceptancePerformed": false,
                "realApplicationAcceptancePerformed": false,
                "systemInputDispatched": false,
                "desktopSwitchAttempted": false
            })
            .as_object()
            .cloned()
            .unwrap_or_default())
        })
        .unwrap();
    let result = worker.join().unwrap();
    let cleanup = native.close("native_control_probe_finished");
    let after = SessionSnapshot::capture();
    let mut observation = JsonObject::new();
    after
        .observation_since(before)
        .attach(&mut observation, true);
    observation.insert("foregroundBefore".to_string(), json!(before.foreground));
    observation.insert("foregroundAfter".to_string(), json!(after.foreground));
    observation.insert("cursorBefore".to_string(), json!(before.cursor));
    observation.insert("cursorAfter".to_string(), json!(after.cursor));
    println!(
        "owned-desktop-native-control-probe={}",
        json!({
            "processCreationSucceeded": launched["processCreationSucceeded"],
            "processResumeAcknowledged": launched["processResumeAcknowledged"],
            "processAdmissionVerified": launched["processAdmissionVerified"],
            "nativeResult": result.as_ref().ok(),
            "nativeFailure": result.as_ref().err().map(error_detail),
            "sessionObservation": observation,
            "cleanup": cleanup.as_ref().ok(),
            "cleanupFailure": cleanup.as_ref().err().map(error_detail)
        })
    );
    assert_eq!(cleanup.unwrap()["closed"], json!(true));
    let result = result.unwrap();
    assert_eq!(result["invoke"]["dispatched"], json!(true));
    assert_eq!(result["invoke"]["verified"], json!(false));
    assert_eq!(result["expectedTitleObserved"], json!(true));
    assert_eq!(result["visualChangeObserved"], json!(true));
    assert_eq!(result["expectedMarkerResultVerified"], json!(true));
    assert_eq!(observation["foregroundPreserved"], json!(true));
    assert_eq!(observation["cursorPreserved"], json!(true));
}

#[test]
fn isolated_control_fixture() {
    // The ordinary unit-test invocation does not create a visible window.
    // The parent explicitly launches this test on its owned non-input desktop.
    if !thread_desktop_name(unsafe { GetCurrentThreadId() })
        .unwrap()
        .starts_with("wcm-isolated-")
    {
        return;
    }
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows::Win32::Foundation::{COLORREF, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect, PAINTSTRUCT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HMENU, MSG, RegisterClassW,
        SetWindowTextW, ShowWindow, TranslateMessage, WM_COMMAND, WM_PAINT, WNDCLASSW, WS_CHILD,
        WS_EX_NOACTIVATE, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    };

    static CLICKED: AtomicBool = AtomicBool::new(false);
    unsafe extern "system" fn proc(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if message == WM_COMMAND && wp.0 & 0xffff == 77 {
            CLICKED.store(true, Ordering::Release);
            let title = wide(CLICKED_TITLE);
            let _ = unsafe { SetWindowTextW(hwnd, PCWSTR(title.as_ptr())) };
            let _ = unsafe { InvalidateRect(Some(hwnd), None, true) };
            return LRESULT(0);
        }
        if message == WM_PAINT {
            let mut paint = PAINTSTRUCT::default();
            let dc = unsafe { BeginPaint(hwnd, &mut paint) };
            let color = if CLICKED.load(Ordering::Acquire) {
                COLORREF(32 | (240 << 8) | (32 << 16))
            } else {
                COLORREF(240 | (32 << 8) | (32 << 16))
            };
            let brush = unsafe { CreateSolidBrush(color) };
            let marker = RECT {
                left: 16,
                top: 16,
                right: 160,
                bottom: 72,
            };
            let _ = unsafe { FillRect(dc, &marker, brush) };
            let _ = unsafe { DeleteObject(brush.into()) };
            let _ = unsafe { EndPaint(hwnd, &paint) };
            return LRESULT(0);
        }
        unsafe { DefWindowProcW(hwnd, message, wp, lp) }
    }
    let class = wide("WcmOwnedDesktopNativeControlFixture");
    let title = wide(CONTROL_TITLE);
    let wnd = WNDCLASSW {
        lpfnWndProc: Some(proc),
        lpszClassName: PCWSTR(class.as_ptr()),
        ..Default::default()
    };
    assert_ne!(unsafe { RegisterClassW(&wnd) }, 0);
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_NOACTIVATE,
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW,
            120,
            120,
            360,
            220,
            None,
            None,
            None,
            None,
        )
    }
    .unwrap();
    let button_class = wide("BUTTON");
    let button_title = wide("Commit marker");
    let _button = unsafe {
        CreateWindowExW(
            WS_EX_NOACTIVATE,
            PCWSTR(button_class.as_ptr()),
            PCWSTR(button_title.as_ptr()),
            WS_CHILD | WS_VISIBLE,
            180,
            16,
            140,
            40,
            Some(hwnd),
            Some(HMENU(77usize as *mut _)),
            None,
            None,
        )
    }
    .unwrap();
    let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
    let mut message = MSG::default();
    loop {
        let status = unsafe { GetMessageW(&mut message, None, 0, 0) };
        if status.0 <= 0 {
            break;
        }
        let _ = unsafe { TranslateMessage(&message) };
        let _ = unsafe { DispatchMessageW(&message) };
    }
}
