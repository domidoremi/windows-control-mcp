use super::*;

const CONTROL_TITLE: &str = "Wcm isolated native control ready";
const CLICKED_TITLE: &str = "Wcm isolated native control clicked";
const CONTROL_FIXTURE: &str =
    "providers::isolated_desktop::windows::tests::control::isolated_control_fixture";

#[test]
fn owned_desktop_wake_distinguishes_z_order_acknowledgment_from_native_readback() {
    use windows::Win32::Foundation::{LRESULT, WPARAM};
    use windows::Win32::System::StationsAndDesktops::SetThreadDesktop;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindow, GetWindowLongPtrW,
        GW_HWNDLAST, GWLP_USERDATA, HWND_BOTTOM, HWND_TOP, RegisterClassW, SetWindowLongPtrW,
        SetWindowPos, ShowWindow, SW_MINIMIZE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOSIZE, SWP_NOZORDER, UnregisterClassW, WINDOWPOS, WM_WINDOWPOSCHANGING, WNDCLASSW,
        WS_EX_NOACTIVATE, WS_OVERLAPPEDWINDOW,
    };

    unsafe extern "system" fn proc(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if message == WM_WINDOWPOSCHANGING && unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } != 0 {
            let position = unsafe { &mut *(lp.0 as *mut WINDOWPOS) };
            if position.hwndInsertAfter == HWND_BOTTOM {
                position.flags |= SWP_NOZORDER;
                return LRESULT(0);
            }
        }
        unsafe { DefWindowProcW(hwnd, message, wp, lp) }
    }

    struct Windows {
        class: Vec<u16>,
        handles: Vec<HWND>,
    }
    impl Drop for Windows {
        fn drop(&mut self) {
            for hwnd in self.handles.drain(..).rev() {
                let _ = unsafe { DestroyWindow(hwnd) };
            }
            let _ = unsafe { UnregisterClassW(PCWSTR(self.class.as_ptr()), None) };
        }
    }

    let before = SessionSnapshot::capture();
    let mut native =
        NativeSession::create(&format!("isolated:{}", crate::trace_id()), 60_000, 512).unwrap();
    native.verify_desktop().unwrap();
    let raw = native.desktop.unwrap().0 as isize;
    let worker = thread::spawn(move || {
        // All windows and this fresh thread belong to the non-input desktop.
        unsafe { SetThreadDesktop(HDESK(raw as *mut _)) }.unwrap();
        let mut windows = Windows {
            class: wide(&format!("WcmOwnedWakeZOrder-{}", crate::trace_id())),
            handles: Vec::new(),
        };
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc),
            lpszClassName: PCWSTR(windows.class.as_ptr()),
            ..Default::default()
        };
        assert_ne!(unsafe { RegisterClassW(&class) }, 0);
        for title in ["owned Z-order anchor", "owned wake target"] {
            let title = wide(title);
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_NOACTIVATE,
                    PCWSTR(windows.class.as_ptr()),
                    PCWSTR(title.as_ptr()),
                    WS_OVERLAPPEDWINDOW,
                    0, 0, 120, 80, None, None, None, None,
                )
            }
            .unwrap();
            windows.handles.push(hwnd);
        }
        let hwnd = windows.handles[1];
        let _ = unsafe { ShowWindow(windows.handles[0], SW_SHOWNOACTIVATE) };
        let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
        let _ = unsafe { ShowWindow(hwnd, SW_MINIMIZE) };
        let accepted = crate::providers::window::wake_minimized_window_background(hwnd);
        assert!(accepted.was_minimized && accepted.applied && accepted.z_order_lowered);
        assert_eq!(accepted.z_order_at_bottom, Some(true));
        assert_eq!(unsafe { GetWindow(hwnd, GW_HWNDLAST) }.unwrap(), hwnd);

        unsafe {
            SetWindowPos(
                hwnd, Some(HWND_TOP), 0, 0, 0, 0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )
        }.unwrap();
        assert_ne!(unsafe { GetWindow(hwnd, GW_HWNDLAST) }.unwrap(), hwnd);
        let _ = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 1) };
        let _ = unsafe { ShowWindow(hwnd, SW_MINIMIZE) };
        let rejected = crate::providers::window::wake_minimized_window_background(hwnd);
        assert!(rejected.was_minimized && rejected.applied && rejected.z_order_lowered);
        assert_eq!(rejected.z_order_at_bottom, Some(false));
        assert_eq!(rejected.z_order_above_shell, Some(false));
        assert_ne!(unsafe { GetWindow(hwnd, GW_HWNDLAST) }.unwrap(), hwnd);
        assert!(!rejected.safe_to_continue());
        let mut accepted_evidence = JsonObject::new();
        accepted.attach(&mut accepted_evidence);
        assert_eq!(
            accepted_evidence["wakeZOrderAboveShell"],
            json!(accepted.z_order_above_shell),
        );
        assert_eq!(accepted_evidence["wakeZOrderBoundary"], json!("absolute_bottom"));
        assert_eq!(
            accepted_evidence["wakeZOrderObservationScope"],
            json!("non_topmost_top_level_absolute_or_immediate_shell_neighbor_snapshot"),
        );
        let mut rejected_evidence = JsonObject::new();
        rejected.attach(&mut rejected_evidence);
        assert_eq!(
            rejected_evidence["wakeZOrderAboveShell"],
            json!(rejected.z_order_above_shell),
        );
        assert_eq!(rejected_evidence["wakeZOrderBoundary"], json!("unconfirmed"));
        assert_eq!(
            rejected_evidence["wakeZOrderObservationScope"],
            json!("non_topmost_top_level_absolute_or_immediate_shell_neighbor_snapshot"),
        );
        json!({
            "accepted":accepted_evidence,
            "rejected":rejected_evidence,
            "acceptedBottomReadbackVerified":true,
            "rejectedBottomReadbackVerified":true,
            "strictSessionAcceptancePerformed":false,
            "realApplicationAcceptancePerformed":false,
        })
    });
    let result = worker.join();
    let cleanup = native.close("z_order_readback_probe_finished");
    let mut observation = JsonObject::new();
    SessionSnapshot::capture().observation_since(before).attach(&mut observation, true);
    println!("owned-wake-z-order-readback={}", json!({
        "nativeResult":result.as_ref().ok(),
        "sessionObservation":observation,
        "cleanup":cleanup.as_ref().ok(),
    }));
    result.unwrap();
    assert_eq!(cleanup.unwrap()["closed"], json!(true));
}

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
            // Exercise discovery on a cold UIA root. The first ElementFromHandle on a new
            // desktop can take over a second; keep the tighter budgets for subsequent lookups.
            let runtime = crate::runtime::Runtime::new(crate::types::RuntimeEnv::new());
            let listed = runtime.run_tool("target.list", &json!({
                "windowHandleHash":hash, "controlType":"Button", "timeoutMs":3_000,
                "evidenceLevel":"standard", "maxOutputTokens":2000,
            }));
            if listed["ok"] != true || listed["data"]["searchComplete"] != true {
                return Err(ProviderError::new("verification_failed", "Button discovery incomplete.", listed));
            }
            // Read the same stable UIA tree in one-row pages. System buttons may also be present.
            let mut offset = 0;
            for expected in 0..2usize {
                let page = runtime.run_tool("target.list", &json!({
                    "windowHandleHash":hash, "controlType":"Button", "timeoutMs":3_000,
                    "limit":1, "offset":offset, "evidenceLevel":"standard", "maxOutputTokens":2000,
                }));
                if page["ok"] != true {
                    return Err(ProviderError::new("verification_failed", "Button page lookup failed.", page));
                }
                let data = &page["data"];
                if data["count"] != 1 || data["offset"] != expected
                    || data["controls"][0] != listed["data"]["controls"][expected]
                {
                    return Err(ProviderError::new("verification_failed", "Button page differed from discovery.", page));
                }
                if expected == 0 {
                    offset = data["nextOffset"].as_u64()
                        .ok_or_else(|| ProviderError::unavailable("Missing second button page."))?;
                }
            }
            let discovered = listed["data"]["controls"].as_array().and_then(|items| {
                items.iter().find(|item| item["name"] == "Commit marker")
            }).ok_or_else(|| ProviderError::unavailable("Button missing from discovery."))?;
            for (field, value) in [
                ("name", " MiT mArK "), ("nameExact", "Commit marker"),
                ("nameExact", "commit marker"), ("nameExact", " Commit marker "),
            ] {
                let filtered = runtime.run_tool("target.list", &json!({
                    "windowHandleHash":hash, "controlType":"Button", (field):value, "timeoutMs":3_000,
                    "evidenceLevel":"standard", "maxOutputTokens":2000,
                }));
                let expected: Vec<_> = listed["data"]["controls"].as_array().unwrap().iter()
                    .filter(|row| match field {
                        "name" => row["name"].as_str().is_some_and(|s| s.to_ascii_lowercase().contains("mit mark")),
                        _ => row["name"] == value,
                    }).collect();
                if filtered["ok"] != true || filtered["data"]["searchComplete"] != true
                    || filtered["data"]["controls"] != json!(expected)
                {
                    return Err(ProviderError::new("verification_failed", "Button name filter differed from discovery.", filtered));
                }
            }
            let query = json!({
                "windowHandleHash": hash, "controlType": "Button", "name": discovered["name"]
            });
            let found = crate::providers::uia::uia_find(query.as_object().unwrap(), 1_000)?;
            let button = found["target"].as_object().ok_or_else(|| {
                ProviderError::unavailable("Controlled UIA query did not return a target.")
            })?;
            let class_name = button.get("className").and_then(Value::as_str).filter(|s| !s.trim().is_empty())
                .ok_or_else(|| ProviderError::unavailable("Controlled button class name missing."))?;
            for (class, matches) in [(format!(" {} ", class_name.to_ascii_uppercase()), true),
                (format!("{class_name} no-match"), false)] {
                let filtered = runtime.run_tool("target.list", &json!({
                    "windowHandleHash":hash, "controlType":"Button", "nameExact":"Commit marker",
                    "className":class, "timeoutMs":3_000, "evidenceLevel":"standard",
                }));
                let expected = if matches { json!([discovered]) } else { json!([]) };
                if filtered["ok"] != true || filtered["data"]["searchComplete"] != true
                    || filtered["data"]["controls"] != expected
                    || filtered["evidence"]["dispatched"] != false
                    || filtered["evidence"]["targetStored"] != false
                {
                    return Err(ProviderError::new("verification_failed", "Button class filter differed from discovery.", filtered));
                }
            }
            if discovered["isEnabled"] != true || discovered["isOffscreen"].as_bool().is_none()
                || button.get("isEnabled") != discovered.get("isEnabled")
                || button.get("isOffscreen") != discovered.get("isOffscreen")
            {
                return Err(ProviderError::new("verification_failed", "Button state differed from discovery.", listed));
            }
            // Compare against the stable fixture snapshot, without assuming that an
            // inactive desktop reports its controls as on-screen.
            let filtered = runtime.run_tool("target.list", &json!({
                "windowHandleHash":hash, "controlType":"Button", "timeoutMs":3_000,
                "isEnabled":true, "isOffscreen":discovered["isOffscreen"],
                "evidenceLevel":"standard", "maxOutputTokens":2000,
            }));
            let expected: Vec<_> = listed["data"]["controls"].as_array().unwrap().iter()
                .filter(|row| row["isEnabled"] == true && row["isOffscreen"] == discovered["isOffscreen"])
                .collect();
            if filtered["ok"] != true || filtered["data"]["searchComplete"] != true
                || filtered["data"]["controls"] != json!(expected)
            {
                return Err(ProviderError::new("verification_failed", "Button state filter differed from discovery.", filtered));
            }
            let exact = runtime.run_tool("target.resolve", &json!({
                "kind":"uia", "windowHandleHash":hash, "timeoutMs":1_000,
                "query":{"controlType":"Button", "nameExact":"Commit marker"},
            }));
            if exact["ok"] != true {
                return Err(ProviderError::new("verification_failed", "Exact button lookup failed.", exact));
            }
            let mut legacy_target = button.clone();
            legacy_target.insert("route".to_string(), json!("uia"));
            runtime.set_target("owned-control-button", legacy_target);
            let legacy_action = runtime.run_tool("action.click", &json!({
                "targetId": "owned-control-button", "timeoutMs": 1_000,
            }));
            if legacy_action["ok"] != json!(true) {
                let code = legacy_action["error"]["code"].as_str()
                    .unwrap_or("provider_action_failed").to_string();
                let message = legacy_action["error"]["message"].as_str()
                    .unwrap_or("Controlled legacy action failed.").to_string();
                return Err(ProviderError::new(code, message, legacy_action));
            }
            let invoked = legacy_action["data"].clone();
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
            // The click extends the button name without replacing its HWND. A substring lookup
            // still sees that button, but must not relax the earlier exact target's constraint.
            let renamed = runtime.run_tool("target.resolve", &json!({
                "kind":"uia", "timeoutMs":1_000, "query":query,
            }));
            let stale = runtime.run_tool("action.click", &json!({
                "targetId":exact["data"]["targetId"], "timeoutMs":1_000,
            }));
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
                "legacyActionResult": legacy_action,
                "discoveredButton": discovered,
                "discoveryEvidence": listed["evidence"],
                "exactMatch": exact["data"]["target"]["nameMatch"],
                "renamedButton": renamed["data"]["target"]["name"],
                "sameRuntimeId": button["runtimeIdHash"].is_string()
                    && discovered["runtimeIdHash"] == button["runtimeIdHash"]
                    && exact["data"]["target"]["runtimeIdHash"] == button["runtimeIdHash"]
                    && renamed["data"]["target"]["runtimeIdHash"] == button["runtimeIdHash"],
                "staleCode": stale["error"]["code"],
                "staleMessage": stale["error"]["message"],
                "staleReadError": stale["evidence"]["providerReadError"],
                "staleDispatched": stale["evidence"]["dispatched"],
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
    assert_eq!(result["legacyActionResult"]["ok"], json!(true));
    for key in ["data", "evidence"] {
        let action = &result["legacyActionResult"][key];
        assert_eq!(action["route"], json!("uia-semantic"));
        assert_eq!(action["dispatched"], json!(true));
        assert_eq!(action["verified"], json!(false));
        assert!(action.get("foregroundPreserved").is_some());
        assert!(action.get("cursorPreserved").is_some());
        assert!(action.get("windowMinimizedBefore").is_some());
        assert!(action.get("windowMinimizedAfter").is_some());
    }
    assert_eq!(result["expectedTitleObserved"], json!(true));
    assert_eq!(result["visualChangeObserved"], json!(true));
    assert_eq!(result["expectedMarkerResultVerified"], json!(true));
    assert_eq!(result["discoveredButton"]["controlType"], "Button");
    for key in ["targetStored", "dispatched", "captureAttempted"] {
        assert_eq!(result["discoveryEvidence"][key], false);
    }
    assert_eq!(result["exactMatch"], "exact");
    assert_eq!(result["renamedButton"], "Commit marker again");
    assert_eq!(result["sameRuntimeId"], true);
    assert_eq!(result["staleCode"], "stale_target", "{} / {}", result["staleMessage"], result["staleReadError"]);
    assert_eq!(result["staleDispatched"], false);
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
        PostMessageW, SetWindowTextW, ShowWindow, TranslateMessage, WM_APP, WM_COMMAND, WM_PAINT, WNDCLASSW, WS_CHILD,
        WS_EX_NOACTIVATE, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    };

    static CLICKED: AtomicBool = AtomicBool::new(false);
    unsafe extern "system" fn proc(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if message == WM_COMMAND && wp.0 & 0xffff == 77 {
            CLICKED.store(true, Ordering::Release);
            let renamed = wide("Commit marker again");
            if lp.0 != 0 {
                let _ = unsafe { SetWindowTextW(HWND(lp.0 as *mut _), PCWSTR(renamed.as_ptr())) };
            }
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
    let title = wide("Wcm isolated native control starting");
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
    for (id, y, label) in [(77usize, 16, "Commit marker"), (78, 76, "Other control")] {
        let button_title = wide(label);
        unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE,
                PCWSTR(button_class.as_ptr()),
                PCWSTR(button_title.as_ptr()),
                WS_CHILD | WS_VISIBLE,
                180,
                y,
                140,
                40,
                Some(hwnd),
                Some(HMENU(id as *mut _)),
                None,
                None,
            )
        }
        .unwrap();
    }
    let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
    // Publish readiness only after both buttons exist and the owner pumps messages.
    unsafe { PostMessageW(Some(hwnd), WM_APP, WPARAM(0), LPARAM(0)) }.unwrap();
    let mut message = MSG::default();
    loop {
        let status = unsafe { GetMessageW(&mut message, None, 0, 0) };
        if status.0 <= 0 {
            break;
        }
        if message.hwnd == hwnd && message.message == WM_APP {
            let ready = wide(CONTROL_TITLE);
            unsafe { SetWindowTextW(hwnd, PCWSTR(ready.as_ptr())) }.unwrap();
            continue;
        }
        let _ = unsafe { TranslateMessage(&message) };
        let _ = unsafe { DispatchMessageW(&message) };
    }
}
