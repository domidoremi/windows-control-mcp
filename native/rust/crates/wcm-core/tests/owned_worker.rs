#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[cfg(windows)]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--owned-desktop-worker") => {
            assert_eq!(args.len(), 3);
            if let Err(err) = wcm_core::run_owned_desktop_worker(&args[1], &args[2]) {
                eprintln!("controlled owned worker failed: {err}");
                std::process::exit(1);
            }
        }
        Some("--owned-control-fixture") => windows_test::fixture(),
        _ => windows_test::acceptance(),
    }
}

#[cfg(not(windows))]
fn main() {
    println!("Owned desktop worker integration requires Windows.");
}

#[cfg(windows)]
mod windows_test {
    use std::thread;
    use std::time::{Duration, Instant};

    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use serde_json::{Value, json};
    use wcm_core::{Runtime, types::RuntimeEnv};
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect, PAINTSTRUCT,
    };
    use windows::Win32::System::StationsAndDesktops::{
        GetThreadDesktop, GetUserObjectInformationW, UOI_IO,
    };
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetCursorPos, GetForegroundWindow,
        GetMessageW, HMENU, MSG, RegisterClassW, SW_SHOWNOACTIVATE, SetWindowTextW, ShowWindow,
        TranslateMessage, WM_COMMAND, WM_PAINT, WNDCLASSW, WS_CHILD, WS_EX_NOACTIVATE,
        WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    };
    use windows::core::{BOOL, PCWSTR};

    const TITLE: &str = "Wcm owned worker fixture ready";
    const CLICKED: &str = "Wcm owned worker fixture clicked";

    fn call(runtime: &Runtime, args: Value) -> Value {
        Value::Object(runtime.run_tool("isolation.session", &args))
    }

    fn good(runtime: &Runtime, args: Value) -> Value {
        let result = call(runtime, args);
        assert_eq!(result["ok"], json!(true), "{result}");
        result
    }

    pub(super) fn acceptance() {
        let foreground_before = unsafe { GetForegroundWindow() }.0 as isize;
        let mut cursor_before = POINT::default();
        unsafe { GetCursorPos(&mut cursor_before) }.unwrap();
        let executable = std::env::current_exe().unwrap();
        let mut env = RuntimeEnv::new();
        env.insert(
            "WINDOWS_CONTROL_MCP_ENABLE_ISOLATED_EXECUTION".to_string(),
            "1".to_string(),
        );
        env.insert(
            "WINDOWS_CONTROL_MCP_ENABLE_AUDIT".to_string(),
            "0".to_string(),
        );
        env.insert(
            "WINDOWS_CONTROL_MCP_ISOLATED_WORKER_BIN".to_string(),
            executable.to_string_lossy().to_string(),
        );
        let runtime = Runtime::new(env);
        let created = good(&runtime, json!({"action":"create","ttlMs":30_000}));
        let id = created["data"]["sessionId"].as_str().unwrap().to_string();
        let blocked = call(&runtime, json!({"action":"startWorker","sessionId":id}));
        assert_eq!(blocked["error"]["code"], json!("intrusive_ack_required"));
        assert_eq!(blocked["evidence"]["requestSubmitted"], json!(false));
        let started = good(
            &runtime,
            json!({
                "action":"startWorker","sessionId":id,
                "acknowledgeIntrusive":true,"reason":"Controlled owned-desktop IPC acceptance."
            }),
        );
        assert_eq!(started["data"]["workerReady"], json!(true));
        assert_eq!(started["data"]["workerDesktopVerified"], json!(true));
        assert_eq!(started["data"]["workerProcessJobVerified"], json!(true));
        assert_eq!(
            started["data"]["workerVersion"],
            json!(wcm_core::SERVER_VERSION)
        );
        let launched = good(
            &runtime,
            json!({
                "action":"launch","sessionId":id,"executable":executable.to_string_lossy(),
                "arguments":["--owned-control-fixture"],
                "acknowledgeIntrusive":true,"reason":"Launch only the synthetic owned native button."
            }),
        );
        assert_eq!(launched["data"]["processResumeAcknowledged"], json!(true));
        let deadline = Instant::now() + Duration::from_secs(3);
        let hash = loop {
            let inspect = good(&runtime, json!({"action":"inspect","sessionId":id}));
            if let Some(target) = inspect["data"]["windows"]
                .as_array()
                .unwrap()
                .iter()
                .find(|window| window["title"] == json!(TITLE))
            {
                break target["windowHandleHash"].as_str().unwrap().to_string();
            }
            assert!(
                Instant::now() < deadline,
                "Owned fixture window was not observed: {inspect}"
            );
            thread::sleep(Duration::from_millis(20));
        };
        let foreign = call(
            &runtime,
            json!({
                "action":"capture","sessionId":id,"windowHandleHash":"0123456789abcdef"
            }),
        );
        assert_eq!(foreign["error"]["code"], json!("target_not_found"));
        assert_eq!(foreign["evidence"]["dispatched"], json!(false));
        let first = good(
            &runtime,
            json!({
                "action":"capture","sessionId":id,"windowHandleHash":hash,"includePixels":true
            }),
        );
        assert_eq!(first["data"]["workerRequestCompleted"], json!(true));
        assert_eq!(
            first["data"]["workerResult"]["captureReliable"],
            json!(true)
        );
        assert_eq!(
            first["data"]["workerResult"]["visualChangeObserved"],
            Value::Null
        );
        assert_eq!(
            first["data"]["workerResult"]["captureFrameByteBudget"],
            json!(64 * 1024 * 1024)
        );
        assert_eq!(
            first["data"]["workerResult"]["captureFrameByteCount"],
            json!(first["data"]["workerResult"]["width"].as_u64().unwrap()
                * first["data"]["workerResult"]["height"].as_u64().unwrap() * 4)
        );
        let before_frame = wcm_core::providers::vision::decode_png_bytes(
            &STANDARD
                .decode(first["data"]["workerResult"]["pngBase64"].as_str().unwrap())
                .unwrap(),
        )
        .unwrap();
        let red = before_frame
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[0] > 200 && pixel[1] < 80 && pixel[2] < 80)
            .count();
        let found = good(
            &runtime,
            json!({
                "action":"find","sessionId":id,"windowHandleHash":hash,
                "selectors":{"controlType":"Button","name":"Commit marker"}
            }),
        );
        let target = &found["data"]["workerResult"]["target"];
        let invoked = good(
            &runtime,
            json!({
                "action":"interact","sessionId":id,"windowHandleHash":hash,
                "operation":"invoke","selectors":{
                    "controlType":"Button","name":"Commit marker","runtimeIdHash":target["runtimeIdHash"]
                }
            }),
        );
        assert_eq!(invoked["data"]["dispatched"], json!(true));
        assert_eq!(invoked["data"]["verified"], json!(false));
        assert_eq!(
            invoked["data"]["workerResult"]["postDispatchWindowIdentityVerified"],
            json!(true)
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let inspect = good(&runtime, json!({"action":"inspect","sessionId":id}));
            if inspect["data"]["windows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|window| {
                    window["windowHandleHash"] == json!(hash) && window["title"] == json!(CLICKED)
                })
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Expected owned fixture title was not independently observed."
            );
            thread::sleep(Duration::from_millis(20));
        }
        let second = good(
            &runtime,
            json!({
                "action":"capture","sessionId":id,"windowHandleHash":hash,"includePixels":true
            }),
        );
        assert_eq!(
            second["data"]["workerResult"]["visualChangeObserved"],
            json!(true)
        );
        let after_frame = wcm_core::providers::vision::decode_png_bytes(
            &STANDARD
                .decode(
                    second["data"]["workerResult"]["pngBase64"]
                        .as_str()
                        .unwrap(),
                )
                .unwrap(),
        )
        .unwrap();
        let green = after_frame
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[1] > 200 && pixel[0] < 80 && pixel[2] < 80)
            .count();
        assert!(
            red > 32 && green > 32,
            "Expected marker pixels did not change: red={red}, green={green}"
        );
        let closed = good(&runtime, json!({"action":"close","sessionId":id}));
        assert_eq!(closed["data"]["closed"], json!(true));
        assert_eq!(closed["data"]["processCleanupVerified"], json!(true));
        assert_eq!(
            closed["data"]["workerCleanup"]["workerExitObserved"],
            json!(true)
        );
        assert_eq!(
            closed["data"]["workerCleanup"]["workerIoReleased"],
            json!(true)
        );
        let foreground_after = unsafe { GetForegroundWindow() }.0 as isize;
        let mut cursor_after = POINT::default();
        unsafe { GetCursorPos(&mut cursor_after) }.unwrap();
        println!(
            "owned-worker-ipc-acceptance={}",
            json!({
                "workerReadyObserved":started["data"]["workerReady"],
                "workerDesktopVerified":started["data"]["workerDesktopVerified"],
                "processResumeAcknowledged":launched["data"]["processResumeAcknowledged"],
                "interactionDispatched":invoked["data"]["dispatched"],"providerVerified":invoked["data"]["verified"],
                "expectedTitleObserved":true,"expectedMarkerResultVerified":true,
                "redMarkerPixels":red,"greenMarkerPixels":green,
                "captureRoute":second["data"]["workerNativeRoute"],
                "captureFrameByteBudget":second["data"]["workerResult"]["captureFrameByteBudget"],
                "captureFrameByteCount":second["data"]["workerResult"]["captureFrameByteCount"],
                "wgcError":second["data"]["workerResult"]["wgcError"],
                "visualChangeObserved":second["data"]["workerResult"]["visualChangeObserved"],
                "workerSessionObservation":invoked["data"]["workerResult"]["sessionObservationReason"],
                "foregroundBefore":foreground_before,"foregroundAfter":foreground_after,
                "cursorBefore":[cursor_before.x,cursor_before.y],"cursorAfter":[cursor_after.x,cursor_after.y],
                "workerExitObserved":closed["data"]["workerCleanup"]["workerExitObserved"],
                "workerIoReleased":closed["data"]["workerCleanup"]["workerIoReleased"],
                "systemInputDispatched":false,"desktopSwitchAttempted":false,
                "strictSessionAcceptancePerformed":false,"realApplicationAcceptancePerformed":false
            })
        );
        assert_eq!(foreground_before, foreground_after);
        assert_eq!(
            (cursor_before.x, cursor_before.y),
            (cursor_after.x, cursor_after.y)
        );
    }

    pub(super) fn fixture() {
        // Never create this test window on the user's input desktop.
        let desktop = unsafe { GetThreadDesktop(GetCurrentThreadId()) }.unwrap();
        let mut input = BOOL(0);
        unsafe {
            GetUserObjectInformationW(
                windows::Win32::Foundation::HANDLE(desktop.0),
                UOI_IO,
                Some((&mut input as *mut BOOL).cast()),
                std::mem::size_of::<BOOL>() as u32,
                None,
            )
        }
        .unwrap();
        assert!(!input.as_bool());
        static CLICKED_STATE: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);
        unsafe extern "system" fn proc(
            hwnd: HWND,
            message: u32,
            wp: WPARAM,
            lp: LPARAM,
        ) -> LRESULT {
            if message == WM_COMMAND && wp.0 & 0xffff == 77 {
                CLICKED_STATE.store(true, std::sync::atomic::Ordering::Release);
                let title: Vec<u16> = CLICKED.encode_utf16().chain(Some(0)).collect();
                let _ = unsafe { SetWindowTextW(hwnd, PCWSTR(title.as_ptr())) };
                let _ = unsafe { InvalidateRect(Some(hwnd), None, true) };
                return LRESULT(0);
            }
            if message == WM_PAINT {
                let mut paint = PAINTSTRUCT::default();
                let dc = unsafe { BeginPaint(hwnd, &mut paint) };
                let color = if CLICKED_STATE.load(std::sync::atomic::Ordering::Acquire) {
                    COLORREF(32 | (240 << 8) | (32 << 16))
                } else {
                    COLORREF(240 | (32 << 8) | (32 << 16))
                };
                let brush = unsafe { CreateSolidBrush(color) };
                let rect = RECT {
                    left: 16,
                    top: 16,
                    right: 160,
                    bottom: 72,
                };
                let _ = unsafe { FillRect(dc, &rect, brush) };
                let _ = unsafe { DeleteObject(brush.into()) };
                let _ = unsafe { EndPaint(hwnd, &paint) };
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, message, wp, lp) }
        }
        let class: Vec<u16> = "WcmOwnedWorkerIpcFixture"
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let title: Vec<u16> = TITLE.encode_utf16().chain(Some(0)).collect();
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
        let class: Vec<u16> = "BUTTON".encode_utf16().chain(Some(0)).collect();
        let title: Vec<u16> = "Commit marker".encode_utf16().chain(Some(0)).collect();
        let _button = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE,
                PCWSTR(class.as_ptr()),
                PCWSTR(title.as_ptr()),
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
}
