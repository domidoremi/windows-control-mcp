use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use windows::Win32::Foundation::{COLORREF, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateSolidBrush, EndPaint, FillRect, InvalidateRect, PAINTSTRUCT,
    UpdateWindow,
};
use windows::Win32::UI::HiDpi::{
    AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, DPI_AWARENESS_CONTEXT_UNAWARE,
    GetThreadDpiAwarenessContext, GetWindowDpiAwarenessContext,
    LogicalToPhysicalPointForPerMonitorDPI, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetWindowInfo, HWND_BOTTOM,
    MSG, PM_REMOVE, PeekMessageW, PostMessageW,
    IsIconic, RegisterClassW, SW_SHOWMINNOACTIVE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
    ShowWindow, UnregisterClassW, WINDOWINFO, WM_APP, WM_PAINT, WM_PRINT, WM_PRINTCLIENT, WNDCLASSW,
    WNDPROC, WS_EX_NOACTIVATE, WS_OVERLAPPEDWINDOW,
};
use windows::core::PCWSTR;

static PRINT_WINDOW_CALLS: AtomicUsize = AtomicUsize::new(0);
const PAUSE_PRINT_OWNER: u32 = WM_APP + 74;
static PRINT_OWNER_PAUSED: AtomicBool = AtomicBool::new(false);
static PRINT_OWNER_RELEASE: AtomicBool = AtomicBool::new(false);
static PRINT_OWNER_RETURNED: AtomicBool = AtomicBool::new(false);
static PRINT_OWNER_PAUSE_EXPIRED: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn paused_print_owner_proc(
    hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM,
) -> LRESULT {
    if message == PAUSE_PRINT_OWNER {
        PRINT_OWNER_PAUSED.store(true, Ordering::Release);
        let deadline = Instant::now() + Duration::from_secs(6);
        while !PRINT_OWNER_RELEASE.load(Ordering::Acquire) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        PRINT_OWNER_PAUSE_EXPIRED.store(!PRINT_OWNER_RELEASE.load(Ordering::Acquire), Ordering::Release);
        PRINT_OWNER_RETURNED.store(true, Ordering::Release);
        return LRESULT(0);
    }
    unsafe { print_fixture_proc(hwnd, message, wparam, lparam) }
}

struct PrintOwnerRelease;

impl Drop for PrintOwnerRelease {
    fn drop(&mut self) {
        PRINT_OWNER_RELEASE.store(true, Ordering::Release);
    }
}

unsafe extern "system" fn print_fixture_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_PRINT {
        PRINT_WINDOW_CALLS.fetch_add(1, Ordering::SeqCst);
    }
    if matches!(message, WM_PAINT | WM_PRINTCLIENT) {
        let mut paint = PAINTSTRUCT::default();
        let dc = if message == WM_PAINT {
            unsafe { BeginPaint(hwnd, &mut paint) }
        } else {
            HDC(wparam.0 as *mut std::ffi::c_void)
        };
        let mut client = RECT::default();
        if unsafe { GetClientRect(hwnd, &mut client) }.is_ok() {
            let width = client.right;
            let height = client.bottom;
            for (rect, color) in [
                (
                    RECT {
                        left: 0,
                        top: 0,
                        right: width,
                        bottom: height,
                    },
                    COLORREF(0x0030_2010),
                ),
                (
                    RECT {
                        left: 32,
                        top: 64,
                        right: 44,
                        bottom: 76,
                    },
                    COLORREF(0x0010_20F0),
                ),
                (
                    RECT {
                        left: width - 3,
                        top: height - 3,
                        right: width,
                        bottom: height,
                    },
                    COLORREF(0x0020_F010),
                ),
            ] {
                let brush = unsafe { CreateSolidBrush(color) };
                if !brush.is_invalid() {
                    let _ = unsafe { FillRect(dc, &rect, brush) };
                    let _ = unsafe { DeleteObject(brush.into()) };
                }
            }
        }
        if message == WM_PAINT {
            let _ = unsafe { EndPaint(hwnd, &paint) };
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

unsafe extern "system" fn template_fixture_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if matches!(message, WM_PAINT | WM_PRINTCLIENT) {
        let mut paint = PAINTSTRUCT::default();
        let dc = if message == WM_PAINT {
            unsafe { BeginPaint(hwnd, &mut paint) }
        } else {
            HDC(wparam.0 as *mut std::ffi::c_void)
        };
        let mut client = RECT::default();
        if unsafe { GetClientRect(hwnd, &mut client) }.is_ok() {
            for (rect, color) in std::iter::once((client, COLORREF(0x007F_7F7F))).chain(
                (0..24).map(|x| (
                    RECT { left: 13 + x, top: 17, right: 14 + x, bottom: 41 },
                    COLORREF(if x % 2 == 0 { 0 } else { 0x00FF_FFFF }),
                )),
            ) {
                let brush = unsafe { CreateSolidBrush(color) };
                if !brush.is_invalid() {
                    let _ = unsafe { FillRect(dc, &rect, brush) };
                    let _ = unsafe { DeleteObject(brush.into()) };
                }
            }
        }
        if message == WM_PAINT {
            let _ = unsafe { EndPaint(hwnd, &paint) };
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

struct PrintFixtureDpi(DPI_AWARENESS_CONTEXT);
impl PrintFixtureDpi {
    fn enter(context: DPI_AWARENESS_CONTEXT) -> Self {
        let previous = unsafe { SetThreadDpiAwarenessContext(context) };
        assert!(!previous.0.is_null());
        Self(previous)
    }
}
impl Drop for PrintFixtureDpi {
    fn drop(&mut self) {
        let _ = unsafe { SetThreadDpiAwarenessContext(self.0) };
    }
}

struct PrintFixtureWindow(HWND, Arc<AtomicBool>, Option<std::thread::JoinHandle<bool>>);

static PENDING_PRINT_FIXTURE: Mutex<Option<std::thread::JoinHandle<bool>>> = Mutex::new(None);

impl Drop for PrintFixtureWindow {
    fn drop(&mut self) {
        self.1.store(true, Ordering::Release);
        let deadline = Instant::now() + Duration::from_secs(3);
        while self.2.as_ref().is_some_and(|thread| !thread.is_finished())
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(2));
        }
        let Some(thread) = self.2.take() else { return; };
        if thread.is_finished() {
            let destroyed = thread.join().unwrap_or(false);
            eprintln!("print-fixture-cleanup joined=true destroyAcknowledged={destroyed}");
            if !std::thread::panicking() {
                assert!(destroyed, "Print fixture owner-thread destruction must complete.");
            }
        } else {
            *PENDING_PRINT_FIXTURE.lock().unwrap() = Some(thread);
            eprintln!("print-fixture-cleanup joined=false pendingThreadRetained=true");
            if !std::thread::panicking() {
                panic!("Print fixture owner thread did not finish; it remains retained.");
            }
        }
    }
}

struct PrintFixtureClass(Vec<u16>);
impl Drop for PrintFixtureClass {
    fn drop(&mut self) {
        let _ = unsafe { UnregisterClassW(PCWSTR(self.0.as_ptr()), None) };
    }
}

struct PrintFixturePng(std::path::PathBuf);
impl PrintFixturePng {
    fn new(file_name: String) -> Self {
        // Keep MoveFileExW output fixtures on the workspace filesystem, not a sandboxed system-temp path.
        Self(std::env::current_dir().expect("test cwd").join(file_name))
    }
}
impl Drop for PrintFixturePng {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn print_fixture(
    context: DPI_AWARENESS_CONTEXT,
) -> (
    PrintFixtureClass,
    PrintFixtureWindow,
    RECT,
    RECT,
    NormalizedBounds,
) {
    print_fixture_with_proc(context, Some(print_fixture_proc))
}

fn print_fixture_with_proc(
    context: DPI_AWARENESS_CONTEXT,
    procedure: WNDPROC,
) -> (
    PrintFixtureClass,
    PrintFixtureWindow,
    RECT,
    RECT,
    NormalizedBounds,
) {
    {
        let mut pending = PENDING_PRINT_FIXTURE.lock().unwrap();
        if pending.as_ref().is_some_and(std::thread::JoinHandle::is_finished) {
            assert!(pending.take().unwrap().join().unwrap());
        }
        assert!(pending.is_none(), "Do not create another fixture while owner-thread cleanup is pending.");
    }
    let _creation = PrintFixtureDpi::enter(context);
    let class_name: Vec<u16> = format!("WcmPrintGeometry_{}\0", crate::result::trace_id())
        .encode_utf16()
        .collect();
    let class = WNDCLASSW {
        lpfnWndProc: procedure,
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };
    assert_ne!(unsafe { RegisterClassW(&class) }, 0);
    let class = PrintFixtureClass(class_name);
    let owner_class = class.0.clone();
    let owner_context = context.0 as isize;
    let stop = Arc::new(AtomicBool::new(false));
    let owner_stop = Arc::clone(&stop);
    let (ready, receive) = std::sync::mpsc::sync_channel(1);
    let owner = std::thread::spawn(move || {
        let _creation = PrintFixtureDpi::enter(DPI_AWARENESS_CONTEXT(owner_context as *mut std::ffi::c_void));
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE, PCWSTR(owner_class.as_ptr()), PCWSTR::null(),
                WS_OVERLAPPEDWINDOW, 100, 100, 400, 300, None, None, None, None,
            )
        }.unwrap();
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            SetWindowPos(
                hwnd, Some(HWND_BOTTOM), 0, 0, 0, 0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            ).unwrap();
            let _ = InvalidateRect(Some(hwnd), None, true);
            let _ = UpdateWindow(hwnd);
        }
        ready.send(hwnd.0 as isize).unwrap();
        while !owner_stop.load(Ordering::Acquire) {
            let mut message = MSG::default();
            while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
                unsafe { DispatchMessageW(&message) };
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        unsafe { DestroyWindow(hwnd) }.is_ok()
    });
    let raw = match receive.recv_timeout(Duration::from_secs(3)) {
        Ok(raw) => raw,
        Err(error) => {
            stop.store(true, Ordering::Release);
            *PENDING_PRINT_FIXTURE.lock().unwrap() = Some(owner);
            panic!("Print fixture startup failed; owner thread retained: {error}");
        }
    };
    let window = PrintFixtureWindow(HWND(raw as *mut std::ffi::c_void), stop, Some(owner));
    std::thread::sleep(Duration::from_millis(120));
    let _query = PrintFixtureDpi::enter(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let mut info = WINDOWINFO {
        cbSize: std::mem::size_of::<WINDOWINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetWindowInfo(window.0, &mut info) }.unwrap();
    let visible = dpi::dwm_extended_frame_bounds(window.0).unwrap();
    let bounds = normalize_capture_bounds(visible.left, visible.top, visible.right, visible.bottom);
    (class, window, info.rcWindow, info.rcClient, bounds)
}

#[test]
fn owned_window_memory_png_capture_returns_cropped_bytes_without_file_output() {
    let _host = PrintFixtureDpi::enter(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let (_class, window, _, _, _) = print_fixture(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let hash = crate::providers::window::hash_handle_from_hwnd(window.0);
    let target = visual_target_by_hash(&hash).unwrap();
    let region = CaptureRegion { left: 40, top: 80, width: 12, height: 12 };
    let (metadata, bytes) = screenshot_capture_in_memory_with_region(
        &hash, CaptureOptions::default(), Some(region),
    ).unwrap();
    let image = crate::providers::vision::decode_png_bytes(&bytes).unwrap();
    assert_eq!((image.width, image.height), (12, 12));
    assert_eq!(metadata["captureRegion"], json!(region));
    assert_eq!(metadata["pngDimensions"], json!({"width": 12, "height": 12}));
    assert_eq!(metadata["bytes"], bytes.len());
    assert_eq!(metadata["pngSha256"], format!("{:x}", Sha256::digest(&bytes)));
    assert_eq!(metadata["pngSource"], "memory");
    assert_eq!(metadata["fileSaved"], false);
    assert_eq!(metadata["saveFileRequested"], false);
    assert!(!metadata.contains_key("path"));
    assert_eq!(metadata["captureOutputCompleted"], true);
    assert_eq!(metadata["captureOutputDelivered"], true);
    assert_eq!(metadata["windowMinimizedAfter"], false);
    assert!(visual_target_by_hash(&hash) == Some(target));
}

#[test]
fn live_image_template_exact_search_preserves_resolution_and_presence_waits() {
    use base64::Engine as _;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    use windows::Win32::UI::WindowsAndMessaging::IsWindow;

    let input_tick = || {
        let mut info = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            ..Default::default()
        };
        unsafe { GetLastInputInfo(&mut info) }.as_bool().then_some(info.dwTime)
    };
    let _host = PrintFixtureDpi::enter(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let setup_before = SessionSnapshot::capture();
    let (_class, window, _, client, _) = print_fixture_with_proc(
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, Some(template_fixture_proc),
    );
    let before = SessionSnapshot::capture();
    let input_before = input_tick();
    let hash = crate::providers::window::hash_handle_from_hwnd(window.0);
    let baseline = capture_window_rgba_with_options(&hash, CaptureOptions::default()).unwrap();
    let local_left = (client.left + 13 - baseline.left) as u32;
    let local_top = (client.top + 17 - baseline.top) as u32;
    let mut template_rgba = Vec::with_capacity(24 * 24 * 4);
    for y in 0..24 {
        for x in 0..24 {
            let channel = if x % 2 == 0 { 0 } else { 255 };
            let pixel = [channel, channel, channel, 255];
            template_rgba.extend_from_slice(&pixel);
            let offset = (((local_top + y) * baseline.width + local_left + x) * 4) as usize;
            assert_eq!(&baseline.rgba[offset..offset + 4], &pixel, "pixel ({x},{y})");
        }
    }
    let encode_marker = |height: u32| {
        let mut template_png = Vec::new();
        let mut encoder = png::Encoder::new(&mut template_png, 24, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&template_rgba[..height as usize * 24 * 4]).unwrap();
        writer.finish().unwrap();
        base64::engine::general_purpose::STANDARD.encode(&template_png)
    };
    let query = json!({
        "windowHandleHash": hash,
        "templateBase64": encode_marker(24),
        "minScore": 1.0,
        // Every coarse origin is an odd horizontal displacement from the marker.
        "region": { "left": local_left - 5, "top": local_top - 5, "width": 34, "height": 34 },
    });
    let runtime = crate::runtime::Runtime::new(crate::types::RuntimeEnv::new());
    let resolved = runtime.run_tool("target.resolve", &json!({
        "kind": "image", "query": query, "evidenceLevel": "debug",
    }));
    let present = runtime.run_tool("observe.waitFor", &json!({
        "condition": "image_present", "query": query,
        "timeoutMs": 3000, "intervalMs": 50, "evidenceLevel": "debug",
    }));
    let absent = runtime.run_tool("observe.waitFor", &json!({
        "condition": "image_absent", "query": query,
        "timeoutMs": 250, "intervalMs": 50, "evidenceLevel": "debug",
    }));
    let aligned = runtime.run_tool("target.resolve", &json!({
        "kind": "image", "evidenceLevel": "standard",
        "query": {
            "windowHandleHash": hash, "templateBase64": encode_marker(16), "minScore": 1.0,
            "region": { "left": local_left, "top": local_top, "width": 32, "height": 24 },
        },
    }));
    // The requested area fits the template, but only its first column lies in the frame.
    let mut clipped_query = query.clone();
    clipped_query["region"] = json!({"left":baseline.width - 1, "top":0, "width":24, "height":24});
    let clipped = runtime.run_tool("observe.waitFor", &json!({
        "condition":"image_absent", "query":clipped_query, "timeoutMs":3000, "evidenceLevel":"standard",
    }));
    let after = SessionSnapshot::capture();
    let input_after = input_tick();
    let external = after.observation_since(before);
    let minimized_after = unsafe { IsIconic(window.0) }.as_bool();
    let raw_hwnd = window.0;
    drop(window);
    let window_present_after = unsafe { IsWindow(Some(raw_hwnd)) }.as_bool();
    println!("live_image_template_exact_search={}", json!({
        "resolveResult": &resolved, "presentResult": &present, "absentResult": &absent,
        "baselineCapture": baseline.capture_evidence(),
        "independentlyCheckedMarkerPixels": 24 * 24,
        "expectedPhysicalBounds": {
            "left": client.left + 13, "top": client.top + 17,
            "width": 24, "height": 24,
        },
        "fixtureSetupForegroundBefore": setup_before.foreground,
        "fixtureSetupCursorBefore": setup_before.cursor,
        "foregroundBefore": before.foreground, "foregroundAfter": after.foreground,
        "cursorBefore": before.cursor, "cursorAfter": after.cursor,
        "inputTickBefore": input_before, "inputTickAfter": input_after,
        "independentForegroundPreserved": external.foreground_preserved,
        "independentCursorPreserved": external.cursor_preserved,
        "independentMinimizedAfter": minimized_after,
        "windowPresentAfter": window_present_after,
        "strictSessionAcceptancePerformed": false,
        "realApplicationAcceptancePerformed": false,
        "frameFreshnessVerified": false,
        "inputDispatchPerformed": false,
    }));
    assert_eq!(resolved["ok"], json!(true));
    assert_eq!(resolved["data"]["score"], json!(1.0));
    assert_eq!(resolved["data"]["target"]["bounds"], json!({
        "left": client.left + 13, "top": client.top + 17,
        "width": 24, "height": 24,
    }));
    assert_eq!(aligned["ok"], json!(true));
    assert_eq!(aligned["data"]["target"]["bounds"], json!({
        "left": client.left + 13, "top": client.top + 17,
        "width": 24, "height": 16,
    }));
    assert_eq!(aligned["evidence"]["imageMatch"]["sampleComparisons"], 24 * 16);
    assert_eq!(clipped["error"]["code"], "validation_failed", "{clipped:?}");
    assert_eq!(clipped["evidence"]["degradedReason"], "image_template_does_not_fit");
    assert_eq!(clipped["evidence"]["captureProduced"], true);
    assert_eq!(clipped["evidence"]["searchDimensions"]["width"], 1);
    assert_eq!(clipped["evidence"]["conditionVerified"], false);
    assert_eq!(clipped["evidence"]["observationCompleted"], false);
    assert_eq!(clipped["evidence"]["imageMatch"]["attempted"], false);
    assert_eq!(present["ok"], json!(true));
    assert_eq!(present["data"]["matched"], json!(true));
    assert_eq!(present["data"]["conditionVerified"], json!(true));
    assert_eq!(absent["ok"], json!(false));
    assert_eq!(absent["error"]["code"], json!("timeout"));
    assert_eq!(absent["evidence"]["lastObservation"]["observationStatus"], json!("found"));
    assert_eq!(absent["evidence"]["matched"], json!(false));
    for evidence in [&resolved["evidence"], &present["evidence"], &absent["evidence"], &aligned["evidence"]] {
        let capture_route = evidence["captureRoute"]
            .as_str()
            .expect("capture route evidence");
        assert!(
            matches!(capture_route, "wgc-d3d11" | "print-window"),
            "{evidence:?}"
        );
        assert_eq!(evidence["captureReliable"], json!(true));
        assert_eq!(
            evidence["printWindowFallbackAttempted"],
            json!(capture_route == "print-window")
        );
        assert_eq!(evidence["imageMatch"]["completed"], json!(true));
        assert_eq!(evidence["imageMatch"]["budgetExceeded"], json!(false));
        assert_eq!(evidence["imageMatch"]["bestCandidateScore"], json!(1.0));
    }
    assert_eq!(resolved["data"]["imageMatch"], resolved["evidence"]["imageMatch"]);
    assert_eq!(resolved["data"]["target"]["imageMatch"], resolved["evidence"]["imageMatch"]);
    assert_eq!(present["data"]["imageMatch"], present["evidence"]["imageMatch"]);
    assert_eq!(resolved["evidence"]["verified"], json!(false));
    for destination in [&resolved["data"], &resolved["evidence"], &resolved["data"]["target"]] {
        assert_eq!(destination["dispatched"], json!(false));
        assert_eq!(destination["verified"], json!(false));
        assert_eq!(destination["visualChangeObserved"], serde_json::Value::Null);
        assert!(destination.get("visualChangeObserved").is_some());
    }
    for evidence in [&present["evidence"], &absent["evidence"]] {
        assert_eq!(evidence["verified"], json!(false));
    }
    assert!(!minimized_after);
    assert!(!window_present_after);
}

#[test]
fn live_visual_wait_sequence_retains_initial_background_wake() {
    use base64::Engine as _;
    use std::io::Write as _;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    use windows::Win32::UI::WindowsAndMessaging::IsWindow;

    let started = Instant::now();
    let log_stage = |stage: &str, observation: serde_json::Value| {
        // Bypass libtest capture so a later native crash retains completed stages.
        let mut output = std::io::stderr().lock();
        writeln!(
            output,
            "live_visual_wait_sequence={}",
            json!({
                "stage": stage,
                "elapsedMs": started.elapsed().as_millis(),
                "observation": observation,
            })
        )
        .unwrap();
        output.flush().unwrap();
    };
    let input_tick = || {
        let mut info = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            ..Default::default()
        };
        unsafe { GetLastInputInfo(&mut info) }.as_bool().then_some(info.dwTime)
    };
    let _host = PrintFixtureDpi::enter(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let setup_before = SessionSnapshot::capture();
    log_stage("fixture_setup_started", json!({
        "foreground": setup_before.foreground, "cursor": setup_before.cursor,
        "inputTick": input_tick(),
    }));
    let (_class, window, _, client, _) = print_fixture_with_proc(
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, Some(template_fixture_proc),
    );
    let hash = crate::providers::window::hash_handle_from_hwnd(window.0);
    let setup_after = SessionSnapshot::capture();
    log_stage("fixture_setup_completed", json!({
        "foreground": setup_after.foreground, "cursor": setup_after.cursor,
        "inputTick": input_tick(), "minimized": unsafe { IsIconic(window.0) }.as_bool(),
    }));
    log_stage("baseline_capture_started", json!({ "windowHandleHash": hash }));
    let baseline = capture_window_rgba_with_options(&hash, CaptureOptions::default());
    log_stage(
        if baseline.is_ok() { "baseline_capture_completed" } else { "baseline_capture_failed" },
        match &baseline {
            Ok(frame) => json!({ "capture": frame.capture_evidence() }),
            Err(error) => json!({
                "code": error.code, "message": error.message, "evidence": error.payload,
            }),
        },
    );
    let baseline = baseline.unwrap();
    let local_left = u32::try_from(client.left + 13 - baseline.left).unwrap();
    let local_top = u32::try_from(client.top + 17 - baseline.top).unwrap();
    let mut template_rgba = Vec::with_capacity(24 * 24 * 4);
    for y in 0..24 {
        for x in 0..24 {
            let channel = if x % 2 == 0 { 0 } else { 255 };
            let pixel = [channel, channel, channel, 255];
            template_rgba.extend_from_slice(&pixel);
            let offset = (((local_top + y) * baseline.width + local_left + x) * 4) as usize;
            assert_eq!(&baseline.rgba[offset..offset + 4], &pixel, "pixel ({x},{y})");
        }
    }
    log_stage("baseline_marker_verified", json!({ "independentlyCheckedMarkerPixels": 24 * 24 }));
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, 24, 24);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&template_rgba).unwrap();
        writer.finish().unwrap();
    }
    let runtime = crate::runtime::Runtime::new(crate::types::RuntimeEnv::new());
    let before = SessionSnapshot::capture();
    let input_before = input_tick();
    let mut records = Vec::new();
    for condition in ["image_absent", "text_present"] {
        let condition_before = SessionSnapshot::capture();
        let condition_input_before = input_tick();
        log_stage("condition_started", json!({
            "condition": condition, "foreground": condition_before.foreground,
            "cursor": condition_before.cursor, "inputTick": condition_input_before,
            "minimized": unsafe { IsIconic(window.0) }.as_bool(),
        }));
        let minimize_result = unsafe { ShowWindow(window.0, SW_SHOWMINNOACTIVE) };
        log_stage("condition_minimize_sent", json!({
            "condition": condition,
            "operation": "ShowWindow(SW_SHOWMINNOACTIVE)",
            "previouslyVisible": minimize_result.as_bool(),
        }));
        let minimized_before = unsafe { IsIconic(window.0) }.as_bool();
        log_stage("condition_minimize_observed", json!({
            "condition": condition, "minimized": minimized_before,
        }));
        let query = if condition == "image_absent" {
            json!({
                "windowHandleHash": hash, "minimizedStrategy": "background_wake",
                "templateBase64": base64::engine::general_purpose::STANDARD.encode(&png),
                "minScore": 1.0,
                "region": { "left": local_left, "top": local_top, "width": 24, "height": 24 },
            })
        } else {
            json!({
                "windowHandleHash": hash, "minimizedStrategy": "background_wake",
                "text": "WCM_UNRENDERED_VISUAL_WAIT_SENTINEL_010076",
            })
        };
        // Exercise later samples after native capture/OCR, not a 1.5s latency bound.
        let request = json!({
            "condition": condition, "query": query, "timeoutMs": 10_000,
            "intervalMs": 50, "evidenceLevel": "debug",
        });
        log_stage("condition_query_started", json!({
            "tool": "observe.waitFor",
            "condition": request["condition"],
            "targetHash": request["query"]["windowHandleHash"],
            "minimizedStrategy": request["query"]["minimizedStrategy"],
            "hasImageTemplate": request["query"].get("templateBase64").is_some(),
            "hasTextQuery": request["query"].get("text").is_some(),
            "timeoutMs": request["timeoutMs"],
            "intervalMs": request["intervalMs"],
        }));
        let result = serde_json::Value::Object(runtime.run_tool("observe.waitFor", &request));
        let condition_after = SessionSnapshot::capture();
        let minimized_after = unsafe { IsIconic(window.0) }.as_bool();
        let session_observation = condition_after.observation_since(condition_before);
        let result_evidence = &result["evidence"];
        let first_observation = &result_evidence["firstVisualObservation"];
        let latest_observation = &result_evidence["latestVisualObservation"];
        let record = json!({
            "condition": condition,
            "result": {
                "error": {
                    "code": result["error"]["code"],
                    "message": result["error"]["message"],
                },
                "evidence": {
                    "attempts": result_evidence["attempts"],
                    "dispatched": result_evidence["dispatched"],
                    "matched": result_evidence["matched"],
                    "conditionVerified": result_evidence["conditionVerified"],
                    "verified": result_evidence["verified"],
                    "visualChangeObserved": result_evidence["visualChangeObserved"],
                    "windowMinimizedBefore": result_evidence["windowMinimizedBefore"],
                    "windowMinimizedAfter": result_evidence["windowMinimizedAfter"],
                    "windowStateChanged": result_evidence["windowStateChanged"],
                    "windowStateChangeObserved": result_evidence["windowStateChangeObserved"],
                    "minimizedWakeAttempted": result_evidence["minimizedWakeAttempted"],
                    "minimizedWakeApplied": result_evidence["minimizedWakeApplied"],
                    "wokeFromMinimized": result_evidence["wokeFromMinimized"],
                    "visualWaitObservationScope": result_evidence["visualWaitObservationScope"],
                    "wakeForegroundPreserved": result_evidence["wakeForegroundPreserved"],
                    "wakeCursorPreserved": result_evidence["wakeCursorPreserved"],
                    "wakeTargetIdentityMatched": result_evidence["wakeTargetIdentityMatched"],
                    "wakeTargetIdentityPhase": result_evidence["wakeTargetIdentityPhase"],
                    "wakeError": result_evidence["wakeError"],
                    "degradedReason": result_evidence["degradedReason"],
                    "sessionObservationReason": result_evidence["sessionObservationReason"],
                    "firstVisualObservation": {
                        "minimizedWakeApplied": first_observation["minimizedWakeApplied"],
                    },
                    "latestVisualObservation": {
                        "minimizedWakeAttempted": latest_observation["minimizedWakeAttempted"],
                        "captureProduced": latest_observation["captureProduced"],
                        "captureRoute": latest_observation["captureRoute"],
                        "captureReliable": latest_observation["captureReliable"],
                        "captureOutputDelivered": latest_observation["captureOutputDelivered"],
                        "printWindowFallbackAttempted": latest_observation["printWindowFallbackAttempted"],
                        "sessionObservationReason": latest_observation["sessionObservationReason"],
                    },
                },
            },
            "independentMinimizedBefore": minimized_before,
            "independentMinimizedAfter": minimized_after,
            "foregroundBefore": condition_before.foreground,
            "foregroundAfter": condition_after.foreground,
            "cursorBefore": condition_before.cursor, "cursorAfter": condition_after.cursor,
            "inputTickBefore": condition_input_before, "inputTickAfter": input_tick(),
            "independentForegroundPreserved": session_observation.foreground_preserved,
            "independentCursorPreserved": session_observation.cursor_preserved,
        });
        log_stage("condition_completed", record);
        // Assert the actual response after cleanup, never the abbreviated log projection.
        records.push((result, minimized_before, minimized_after));
    }
    let after = SessionSnapshot::capture();
    let session_observation = after.observation_since(before);
    let input_after = input_tick();
    let raw_hwnd = window.0;
    log_stage("fixture_cleanup_started", json!({
        "foreground": after.foreground, "cursor": after.cursor, "inputTick": input_after,
        "minimized": unsafe { IsIconic(window.0) }.as_bool(),
    }));
    drop(window);
    let window_present_after_cleanup = unsafe { IsWindow(Some(raw_hwnd)) }.as_bool();
    let after_cleanup = SessionSnapshot::capture();
    let input_after_cleanup = input_tick();
    log_stage("fixture_cleanup_completed", json!({
        "baselineRoute": baseline.route,
        "independentlyCheckedMarkerPixels": 24 * 24,
        "fixtureSetupForegroundBefore": setup_before.foreground,
        "fixtureSetupCursorBefore": setup_before.cursor,
        "foregroundBefore": before.foreground, "foregroundAfter": after.foreground,
        "foregroundAfterCleanup": after_cleanup.foreground,
        "cursorBefore": before.cursor, "cursorAfter": after.cursor,
        "cursorAfterCleanup": after_cleanup.cursor,
        "inputTickBefore": input_before, "inputTickAfter": input_after,
        "inputTickAfterCleanup": input_after_cleanup,
        "independentForegroundPreserved": session_observation.foreground_preserved,
        "independentCursorPreserved": session_observation.cursor_preserved,
        "windowPresentAfterCleanup": window_present_after_cleanup,
        "strictSessionAcceptancePerformed": false, "realApplicationAcceptancePerformed": false,
        "frameFreshnessVerified": false, "inputDispatchPerformed": false,
    }));
    for (result, minimized_before, minimized_after) in records {
        let evidence = &result["evidence"];
        assert_eq!(result["error"]["code"], json!("timeout"), "{result}");
        assert!(evidence["attempts"].as_u64().is_some_and(|attempts| attempts > 1), "{result}");
        assert!(minimized_before);
        assert!(!minimized_after);
        assert_eq!(evidence["windowMinimizedBefore"], json!(true), "{result}");
        assert_eq!(evidence["windowMinimizedAfter"], json!(false));
        assert_eq!(evidence["windowStateChanged"], json!(true));
        assert_eq!(evidence["windowStateChangeObserved"], json!(true));
        assert_eq!(evidence["minimizedWakeAttempted"], json!(true));
        assert_eq!(evidence["minimizedWakeApplied"], json!(true));
        assert_eq!(evidence["wokeFromMinimized"], json!(true));
        assert_eq!(evidence["visualWaitObservationScope"], json!("fixed_window_provider_samples"));
        assert_eq!(evidence["firstVisualObservation"]["minimizedWakeApplied"], json!(true));
        assert_eq!(evidence["latestVisualObservation"]["minimizedWakeAttempted"], json!(false));
        assert_eq!(evidence["latestVisualObservation"]["captureProduced"], json!(true));
        for key in ["dispatched", "matched", "conditionVerified", "verified"] {
            assert_eq!(evidence[key], json!(false), "{key}");
        }
        assert_eq!(evidence.get("visualChangeObserved"), Some(&serde_json::Value::Null));
        assert!(evidence.get("frameWaitObservationScope").is_none());
    }
    assert!(!window_present_after_cleanup);
}

#[test]
fn live_frame_wait_sequence_retains_baseline_background_wake() {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    use windows::Win32::UI::WindowsAndMessaging::IsWindow;

    let input_tick = || {
        let mut info = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            ..Default::default()
        };
        unsafe { GetLastInputInfo(&mut info) }.as_bool().then_some(info.dwTime)
    };
    let _host = PrintFixtureDpi::enter(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let setup_before = SessionSnapshot::capture();
    let (_class, window, _, _, _) = print_fixture(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let _ = unsafe { ShowWindow(window.0, SW_SHOWMINNOACTIVE) };
    let minimized_before = unsafe { IsIconic(window.0) }.as_bool();
    let before = SessionSnapshot::capture();
    let input_before = input_tick();
    let hash = crate::providers::window::hash_handle_from_hwnd(window.0);
    let runtime = crate::runtime::Runtime::new(crate::types::RuntimeEnv::new());
    let result = runtime.run_tool("observe.waitFor", &json!({
        "condition": "frame_changed", "minChangeRatio": 1.0,
        "query": { "windowHandleHash": hash, "minimizedStrategy": "background_wake" },
        "timeoutMs": 3000, "intervalMs": 50, "evidenceLevel": "debug",
    }));
    let minimized_after = unsafe { IsIconic(window.0) }.as_bool();
    let _ = unsafe { ShowWindow(window.0, SW_SHOWMINNOACTIVE) };
    let baseline_only_minimized_before = unsafe { IsIconic(window.0) }.as_bool();
    let baseline_only = runtime.run_tool("observe.waitFor", &json!({
        "condition": "frame_changed", "minChangeRatio": 1.0,
        "query": { "windowHandleHash": hash, "minimizedStrategy": "background_wake" },
        "timeoutMs": 50, "intervalMs": 50, "evidenceLevel": "debug",
    }));
    let baseline_only_minimized_after = unsafe { IsIconic(window.0) }.as_bool();
    let after = SessionSnapshot::capture();
    let input_after = input_tick();
    let raw_hwnd = window.0;
    drop(window);
    let present_after_cleanup = unsafe { IsWindow(Some(raw_hwnd)) }.as_bool();
    let after_cleanup = SessionSnapshot::capture();
    let input_after_cleanup = input_tick();
    println!("live_frame_wait_sequence={}", json!({
        "result": result, "baselineOnly": baseline_only, "fixtureMinimizeCallIssued": true,
        "minimizedBefore": minimized_before, "minimizedAfter": minimized_after,
        "baselineOnlyMinimizedBefore": baseline_only_minimized_before,
        "baselineOnlyMinimizedAfter": baseline_only_minimized_after,
        "fixtureSetupForegroundBefore": setup_before.foreground,
        "fixtureSetupCursorBefore": setup_before.cursor,
        "foregroundBefore": before.foreground, "foregroundAfter": after.foreground,
        "foregroundAfterCleanup": after_cleanup.foreground,
        "cursorBefore": before.cursor, "cursorAfter": after.cursor,
        "cursorAfterCleanup": after_cleanup.cursor,
        "inputTickBefore": input_before, "inputTickAfter": input_after,
        "inputTickAfterCleanup": input_after_cleanup,
        "independentForegroundPreserved": after.observation_since(before).foreground_preserved,
        "independentCursorPreserved": after.observation_since(before).cursor_preserved,
        "windowPresentAfterCleanup": present_after_cleanup,
        "strictSessionAcceptancePerformed": false, "realApplicationAcceptancePerformed": false,
        "frameFreshnessVerified": false, "inputDispatchPerformed": false,
    }));
    let evidence = &result["evidence"];
    assert!(evidence["attempts"].as_u64().is_some_and(|attempts| attempts > 0), "{result:?}");
    assert_eq!(evidence["beforeCapture"]["minimizedWakeApplied"], json!(true), "{result:?}");
    assert_eq!(evidence["afterCapture"]["captureProduced"], json!(true), "{result:?}");
    assert_eq!(evidence["afterCapture"]["minimizedWakeAttempted"], json!(false));
    assert_eq!(evidence["windowMinimizedBefore"], json!(true));
    assert_eq!(evidence["windowMinimizedAfter"], json!(false));
    assert_eq!(evidence["windowStateChanged"], json!(true));
    assert_eq!(evidence["windowStateChangeObserved"], json!(true));
    assert_eq!(evidence["minimizedWakeAttempted"], json!(true));
    assert_eq!(evidence["minimizedWakeApplied"], json!(true));
    assert_eq!(evidence["wokeFromMinimized"], json!(true));
    assert_eq!(evidence["dispatched"], json!(false));
    assert_eq!(evidence["verified"], json!(false));
    assert_eq!(evidence["conditionVerified"], result["ok"]);
    assert_eq!(baseline_only["error"]["code"], json!("timeout"));
    let baseline_only_evidence = &baseline_only["evidence"];
    assert_eq!(baseline_only_evidence["attempts"], json!(0));
    assert_eq!(baseline_only_evidence["windowMinimizedBefore"], json!(true));
    assert_eq!(baseline_only_evidence["windowMinimizedAfter"], json!(false));
    assert_eq!(baseline_only_evidence["minimizedWakeApplied"], json!(true));
    assert_eq!(baseline_only_evidence["lastObservation"]["observationStatus"], json!("baseline_captured"));
    assert_eq!(baseline_only_evidence["visualChangeObserved"], serde_json::Value::Null);
    assert!(baseline_only_evidence.get("visualChangeObserved").is_some());
    assert!(baseline_only_evidence.get("afterCapture").is_none());
    for key in ["dispatched", "observationCompleted", "matched", "conditionVerified", "verified"] {
        assert_eq!(baseline_only_evidence[key], json!(false), "{key}");
    }
    assert!(baseline_only_minimized_before && !baseline_only_minimized_after);
    assert!(minimized_before && !minimized_after && !present_after_cleanup);
}

#[test]
fn live_wait_change_ratio_rejection_preserves_minimized_window() {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    use windows::Win32::UI::WindowsAndMessaging::IsWindow;

    let input_tick = || {
        let mut info = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            ..Default::default()
        };
        unsafe { GetLastInputInfo(&mut info) }.as_bool().then_some(info.dwTime)
    };
    let _host = PrintFixtureDpi::enter(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let setup_before = SessionSnapshot::capture();
    let (_class, window, _, _, _) = print_fixture(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let before = SessionSnapshot::capture();
    let input_before = input_tick();
    let hash = crate::providers::window::hash_handle_from_hwnd(window.0);
    let runtime = crate::runtime::Runtime::new(crate::types::RuntimeEnv::new());
    let mut receipts = Vec::new();
    for ratio in [serde_json::Value::Null, json!(0.0), json!(1.0001)] {
        let _ = unsafe { ShowWindow(window.0, SW_SHOWMINNOACTIVE) };
        let minimized_before = unsafe { IsIconic(window.0) }.as_bool();
        let print_before = PRINT_WINDOW_CALLS.load(Ordering::SeqCst);
        let result = runtime.run_tool("observe.waitFor", &json!({
            "condition": "frame_changed", "minChangeRatio": ratio,
            "query": { "windowHandleHash": hash, "minimizedStrategy": "background_wake" },
            "timeoutMs": 50, "intervalMs": 50, "evidenceLevel": "debug",
        }));
        receipts.push(json!({
            "requestedMinChangeRatio": ratio, "result": result,
            "fixtureMinimizeCallIssued": true, "minimizedBefore": minimized_before,
            "minimizedAfter": unsafe { IsIconic(window.0) }.as_bool(),
            "fixtureWmPrintCallsBefore": print_before,
            "fixtureWmPrintCallsAfter": PRINT_WINDOW_CALLS.load(Ordering::SeqCst),
        }));
    }
    let after = SessionSnapshot::capture();
    let input_after = input_tick();
    let raw_hwnd = window.0;
    drop(window);
    let present_after_cleanup = unsafe { IsWindow(Some(raw_hwnd)) }.as_bool();
    let after_cleanup = SessionSnapshot::capture();
    let input_after_cleanup = input_tick();
    println!("live_wait_change_ratio_rejection={}", json!({
        "receipts": receipts,
        "fixtureSetupForegroundBefore": setup_before.foreground,
        "fixtureSetupCursorBefore": setup_before.cursor,
        "foregroundBefore": before.foreground, "foregroundAfter": after.foreground,
        "foregroundAfterCleanup": after_cleanup.foreground,
        "cursorBefore": before.cursor, "cursorAfter": after.cursor,
        "cursorAfterCleanup": after_cleanup.cursor,
        "inputTickBefore": input_before, "inputTickAfter": input_after,
        "inputTickAfterCleanup": input_after_cleanup,
        "independentForegroundPreserved": after.observation_since(before).foreground_preserved,
        "independentCursorPreserved": after.observation_since(before).cursor_preserved,
        "windowPresentAfterCleanup": present_after_cleanup,
        "strictSessionAcceptancePerformed": false, "realApplicationAcceptancePerformed": false,
        "frameFreshnessVerified": false, "inputDispatchPerformed": false,
    }));
    for receipt in &receipts {
        let result = &receipt["result"];
        assert_eq!(result["ok"], json!(false));
        assert_eq!(result["error"]["code"], json!("validation_failed"), "{receipt:?}");
        let evidence = &result["evidence"];
        assert_eq!(evidence["inputPath"], json!("$.minChangeRatio"));
        assert_eq!(evidence["degradedReason"], json!("wait_min_change_ratio_invalid"));
        assert_eq!(evidence["route"], json!("none"));
        assert_eq!(evidence["observationStatus"], json!("unavailable"));
        for key in [
            "captureAttempted", "captureProduced", "captureFrameReadbackCompleted",
            "captureOutputDelivered", "printWindowFallbackAttempted",
            "minimizedWakeAttempted", "minimizedWakeApplied", "dispatched",
            "observationCompleted", "matched", "conditionVerified", "verified",
            "intrusiveFallbackRequired",
        ] {
            assert_eq!(evidence[key], json!(false), "{key}");
        }
        assert_eq!(evidence["visualChangeObserved"], serde_json::Value::Null);
        assert!(evidence.get("visualChangeObserved").is_some());
        assert!(result.get("data").is_none());
        assert!(evidence.get("lastObservation").is_none());
        assert_eq!(receipt["fixtureWmPrintCallsBefore"], receipt["fixtureWmPrintCallsAfter"]);
        assert_eq!(receipt["minimizedBefore"], json!(true));
        assert_eq!(receipt["minimizedAfter"], json!(true));
    }
    assert!(!present_after_cleanup);
}

#[test]
fn live_image_match_budget_preserves_incomplete_observation_and_background_wake() {
    use base64::Engine as _;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    use windows::Win32::UI::WindowsAndMessaging::IsWindow;

    let input_tick = || {
        let mut info = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            ..Default::default()
        };
        unsafe { GetLastInputInfo(&mut info) }.as_bool().then_some(info.dwTime)
    };
    let _host = PrintFixtureDpi::enter(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let setup_before = SessionSnapshot::capture();
    let (_class, window, _, client, _) = print_fixture_with_proc(
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, Some(template_fixture_proc),
    );
    let before = SessionSnapshot::capture();
    let input_before = input_tick();
    let hash = crate::providers::window::hash_handle_from_hwnd(window.0);
    let baseline = capture_window_rgba_with_options(&hash, CaptureOptions::default()).unwrap();
    let local_left = u32::try_from(client.left + 64 - baseline.left).unwrap();
    let local_top = u32::try_from(client.top + 64 - baseline.top).unwrap();
    assert!(local_left + 256 <= baseline.width && local_top + 160 <= baseline.height);
    for y in local_top..local_top + 160 {
        for x in local_left..local_left + 256 {
            let offset = ((y * baseline.width + x) * 4) as usize;
            assert_eq!(&baseline.rgba[offset..offset + 4], &[127, 127, 127, 255]);
        }
    }
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, 128, 128);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[126, 126, 126, 255].repeat(128 * 128)).unwrap();
        writer.finish().unwrap();
    }
    let mut query = json!({
        "windowHandleHash": hash,
        "templateBase64": base64::engine::general_purpose::STANDARD.encode(&png),
        "minScore": 0.9,
        "region": { "left": local_left, "top": local_top, "width": 256, "height": 160 },
    });
    let runtime = crate::runtime::Runtime::new(crate::types::RuntimeEnv::new());
    let resolve = runtime.run_tool("target.resolve", &json!({
        "kind": "image", "query": query, "evidenceLevel": "standard",
    }));
    let present = runtime.run_tool("observe.waitFor", &json!({
        "condition": "image_present", "query": query,
        "timeoutMs": 50, "intervalMs": 50, "evidenceLevel": "summary",
    }));
    let absent = runtime.run_tool("observe.waitFor", &json!({
        "condition": "image_absent", "query": query,
        "timeoutMs": 50, "intervalMs": 50, "evidenceLevel": "debug",
    }));
    let _ = unsafe { ShowWindow(window.0, SW_SHOWMINNOACTIVE) };
    let minimized_before_report = unsafe { IsIconic(window.0) }.as_bool();
    let report_only = runtime.run_tool("target.resolve", &json!({
        "kind": "image", "query": query, "evidenceLevel": "debug",
    }));
    let minimized_after_report = unsafe { IsIconic(window.0) }.as_bool();
    query["minimizedStrategy"] = json!("background_wake");
    let woke = runtime.run_tool("target.resolve", &json!({
        "kind": "image", "query": query, "evidenceLevel": "debug",
    }));
    let minimized_after_wake = unsafe { IsIconic(window.0) }.as_bool();
    query["region"]["width"] = json!(128);
    query["region"]["height"] = json!(128);
    let narrowed = runtime.run_tool("target.resolve", &json!({
        "kind": "image", "query": query, "evidenceLevel": "debug",
    }));
    query["minScore"] = json!(1.0);
    let completed_absence = runtime.run_tool("observe.waitFor", &json!({
        "condition": "image_absent", "query": query,
        "timeoutMs": 3000, "intervalMs": 50, "evidenceLevel": "debug",
    }));
    let after = SessionSnapshot::capture();
    let input_after = input_tick();
    let observation = after.observation_since(before);
    let raw_hwnd = window.0;
    drop(window);
    let window_present_after_cleanup = unsafe { IsWindow(Some(raw_hwnd)) }.as_bool();
    let after_cleanup = SessionSnapshot::capture();
    let input_after_cleanup = input_tick();
    println!("live_image_match_budget={}", json!({
        "resolveResult": &resolve, "presentResult": &present, "absentResult": &absent,
        "reportOnlyResult": &report_only, "backgroundWakeResult": &woke,
        "narrowedRegionResult": &narrowed, "completedAbsenceResult": &completed_absence,
        "baselineCapture": baseline.capture_evidence(),
        "independentlyCheckedRegionPixels": 256 * 160,
        "regionDimensions": [256, 160], "templateDimensions": [128, 128],
        "minimumExactSampleComparisonsForUniformRegion": 129u64 * 33 * 128 * 128,
        "fixtureSetupForegroundBefore": setup_before.foreground,
        "fixtureSetupCursorBefore": setup_before.cursor,
        "foregroundBefore": before.foreground, "foregroundAfter": after.foreground,
        "foregroundAfterCleanup": after_cleanup.foreground,
        "cursorBefore": before.cursor, "cursorAfter": after.cursor,
        "cursorAfterCleanup": after_cleanup.cursor,
        "inputTickBefore": input_before, "inputTickAfter": input_after,
        "inputTickAfterCleanup": input_after_cleanup,
        "independentForegroundPreserved": observation.foreground_preserved,
        "independentCursorPreserved": observation.cursor_preserved,
        "minimizedBeforeReport": minimized_before_report,
        "minimizedAfterReport": minimized_after_report,
        "minimizedAfterWake": minimized_after_wake,
        "windowPresentAfterCleanup": window_present_after_cleanup,
        "strictSessionAcceptancePerformed": false,
        "realApplicationAcceptancePerformed": false,
        "frameFreshnessVerified": false,
        "inputDispatchPerformed": false,
    }));
    for result in [&resolve, &present, &absent, &woke] {
        assert_eq!(result["ok"], json!(false));
        assert_eq!(result["error"]["code"], json!("budget_exceeded"));
        assert_eq!(result["error"]["nextAction"], json!(crate::providers::vision::IMAGE_MATCH_BUDGET_NEXT_ACTION));
        let evidence = &result["evidence"];
        assert_eq!(evidence["route"], json!("image-template"));
        assert_eq!(evidence["degradedReason"], json!("image_match_budget_exceeded"));
        assert_eq!(evidence["observationCompleted"], json!(false));
        assert_eq!(evidence["observationStatus"], json!("incomplete"));
        assert_eq!(evidence["imageMatch"]["sampleComparisons"], json!(50_000_000));
        assert_eq!(evidence["imageMatch"]["sampleComparisonBudget"], json!(50_000_000));
        assert_eq!(evidence["imageMatch"]["phase"], json!("exact"));
        assert_eq!(evidence["imageMatch"]["attempted"], json!(true));
        assert_eq!(evidence["imageMatch"]["completed"], json!(false));
        assert_eq!(evidence["imageMatch"]["budgetExceeded"], json!(true));
        assert!((evidence["imageMatch"]["bestCandidateScore"].as_f64().unwrap()
            - (1.0 - 1.0 / 255.0)).abs() < 1e-12);
        for key in ["captureAttempted", "captureProduced", "captureFrameReadbackCompleted", "captureOutputDelivered"] {
            assert_eq!(evidence[key], json!(true), "{key}");
        }
        for key in ["foregroundPreserved", "cursorPreserved", "backgroundSafe"] {
            assert!(evidence.get(key).is_some(), "{key}");
        }
        for key in ["verified", "dispatched", "intrusiveFallbackRequired"] {
            assert_eq!(evidence[key], json!(false), "{key}");
        }
        assert_eq!(evidence["visualChangeObserved"], serde_json::Value::Null);
        assert!(evidence.get("visualChangeObserved").is_some());
        assert!(evidence.get("target").is_none() && !result.contains_key("data"));
    }
    for result in [&present, &absent] {
        assert_eq!(result["evidence"]["matched"], json!(false));
        assert_eq!(result["evidence"]["conditionVerified"], json!(false));
        assert_eq!(result["evidence"]["attempts"], json!(1));
    }
    assert_eq!(report_only["ok"], json!(false));
    assert_eq!(report_only["evidence"]["captureAttempted"], json!(false));
    assert_eq!(report_only["evidence"]["dispatched"], json!(false));
    assert_eq!(report_only["evidence"]["verified"], json!(false));
    assert_eq!(report_only["evidence"]["visualChangeObserved"], serde_json::Value::Null);
    assert!(report_only["evidence"].get("visualChangeObserved").is_some());
    assert!(report_only["evidence"].get("imageMatch").is_none());
    assert_eq!(report_only["error"]["code"], json!("provider_unavailable"));
    assert_eq!(report_only["evidence"]["degradedReason"], json!("minimized_no_frame"));
    for key in ["minimizedWakeAttempted", "minimizedWakeApplied", "windowStateChanged", "intrusiveFallbackRequired"] {
        assert_eq!(report_only["evidence"][key], json!(false), "{key}");
    }
    assert!(!report_only.contains_key("data"));
    let minimized_next_action = report_only["error"]["nextAction"].as_str().unwrap();
    assert!(
        minimized_next_action.contains("query.minimizedStrategy=background_wake"),
        "Missing-frame recovery must identify the explicit wake policy: {minimized_next_action}",
    );
    assert!(minimized_next_action.contains("report_only"));
    assert!(minimized_next_action.contains("changes window state"));
    assert!(minimized_next_action.contains("does not guarantee a fresh frame"));
    assert!(!minimized_next_action.contains("lower minScore if needed"));
    assert!(minimized_before_report && minimized_after_report);
    for key in ["minimizedWakeAttempted", "minimizedWakeApplied", "wokeFromMinimized", "windowStateChanged"] {
        assert_eq!(woke["evidence"][key], json!(true), "{key}");
    }
    assert_eq!(woke["evidence"]["windowMinimizedBefore"], json!(true));
    assert_eq!(woke["evidence"]["windowMinimizedAfter"], json!(false));
    assert_eq!(narrowed["ok"], json!(true));
    assert_eq!(narrowed["data"]["imageMatch"], narrowed["evidence"]["imageMatch"]);
    assert_eq!(narrowed["data"]["target"]["imageMatch"], narrowed["evidence"]["imageMatch"]);
    assert_eq!(narrowed["evidence"]["imageMatch"]["completed"], json!(true));
    assert_eq!(narrowed["evidence"]["imageMatch"]["sampleComparisons"], json!(36_864));
    assert_eq!(narrowed["evidence"]["imageMatch"]["budgetExceeded"], json!(false));
    assert!((narrowed["data"]["score"].as_f64().unwrap() - (1.0 - 1.0 / 255.0)).abs() < 1e-12);
    for destination in [&narrowed["data"], &narrowed["evidence"], &narrowed["data"]["target"]] {
        assert_eq!(destination["dispatched"], json!(false));
        assert_eq!(destination["verified"], json!(false));
        assert_eq!(destination["visualChangeObserved"], serde_json::Value::Null);
        assert!(destination.get("visualChangeObserved").is_some());
    }
    assert_eq!(completed_absence["ok"], json!(true));
    assert_eq!(completed_absence["data"]["conditionVerified"], json!(true));
    assert_eq!(completed_absence["data"]["verified"], json!(false));
    assert_eq!(completed_absence["evidence"]["verified"], json!(false));
    assert_eq!(completed_absence["data"]["imageMatch"], completed_absence["evidence"]["imageMatch"]);
    assert_eq!(completed_absence["evidence"]["imageMatch"]["completed"], json!(true));
    assert_eq!(completed_absence["evidence"]["imageMatch"]["sampleComparisons"], json!(4098));
    assert_eq!(completed_absence["evidence"]["imageMatch"]["bestCandidateScore"], serde_json::Value::Null);
    assert_eq!(completed_absence["data"]["lastObservation"]["observationStatus"], json!("not_found"));
    assert!(!minimized_after_wake && !window_present_after_cleanup);
}

#[test]
fn live_image_template_mask_rejection_preserves_minimized_window() {
    assert_live_image_query_rejection("empty-mask", [0, 127], None, &json!({
        "route": "image-template",
        "degradedReason": "template_mask_empty",
        "templatePngStage": "mask_validation",
        "templateMaskIncludedPixelCount": 0,
    }));
}

#[test]
fn live_image_min_score_rejection_preserves_minimized_window() {
    assert_live_image_query_rejection("invalid-min-score", [255, 255], Some(json!("0.9")), &json!({
        "route": "none",
        "degradedReason": "image_min_score_invalid",
        "inputPath": "$.query.minScore",
        "minScoreValidationAttempted": true,
        "minScoreValidated": false,
        "templatePngReadAttempted": false,
        "templatePngDecodeAttempted": false,
        "templatePngValidationAttempted": false,
    }));
}

fn assert_live_image_query_rejection(
    case: &str,
    alpha: [u8; 2],
    min_score: Option<serde_json::Value>,
    expected: &serde_json::Value,
) {
    use base64::Engine as _;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    use windows::Win32::UI::WindowsAndMessaging::IsWindow;

    let input_tick = || {
        let mut info = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            ..Default::default()
        };
        unsafe { GetLastInputInfo(&mut info) }.as_bool().then_some(info.dwTime)
    };
    let _host = PrintFixtureDpi::enter(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let setup_before = SessionSnapshot::capture();
    let (_class, window, _, _, _) = print_fixture(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let _ = unsafe { ShowWindow(window.0, SW_SHOWMINNOACTIVE) };
    assert!(unsafe { IsIconic(window.0) }.as_bool());
    let before = SessionSnapshot::capture();
    let input_before = input_tick();
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, 2, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[10, 20, 30, alpha[0], 40, 50, 60, alpha[1]]).unwrap();
        writer.finish().unwrap();
    }
    let mut query = json!({
        "windowHandleHash": crate::providers::window::hash_handle_from_hwnd(window.0),
        "minimizedStrategy": "background_wake",
        "templateBase64": base64::engine::general_purpose::STANDARD.encode(&png),
    });
    if let Some(score) = min_score {
        query["minScore"] = score;
    }
    let runtime = crate::runtime::Runtime::new(crate::types::RuntimeEnv::new());
    let resolve = runtime.run_tool("target.resolve", &json!({
        "kind": "image", "query": query, "evidenceLevel": "debug",
    }));
    let minimized_after_resolve = unsafe { IsIconic(window.0) }.as_bool();
    let present = runtime.run_tool("observe.waitFor", &json!({
        "condition": "image_present", "query": query,
        "timeoutMs": 50, "intervalMs": 50, "evidenceLevel": "debug",
    }));
    let minimized_after_present = unsafe { IsIconic(window.0) }.as_bool();
    let absent = runtime.run_tool("observe.waitFor", &json!({
        "condition": "image_absent", "query": query,
        "timeoutMs": 50, "intervalMs": 50, "evidenceLevel": "debug",
    }));
    let minimized_after_absent = unsafe { IsIconic(window.0) }.as_bool();
    let after = SessionSnapshot::capture();
    let input_after = input_tick();
    let observation = after.observation_since(before);
    let raw_hwnd = window.0;
    drop(window);
    let window_present_after_cleanup = unsafe { IsWindow(Some(raw_hwnd)) }.as_bool();
    let after_cleanup = SessionSnapshot::capture();
    let input_after_cleanup = input_tick();
    println!("live_image_query_rejection={}", json!({
        "case": case, "templateAlpha": alpha, "minScoreRequested": query.get("minScore"),
        "resolveResult": &resolve, "presentResult": &present, "absentResult": &absent,
        "fixtureSetupForegroundBefore": setup_before.foreground,
        "fixtureSetupCursorBefore": setup_before.cursor,
        "foregroundBefore": before.foreground, "foregroundAfter": after.foreground,
        "foregroundAfterCleanup": after_cleanup.foreground,
        "cursorBefore": before.cursor, "cursorAfter": after.cursor,
        "cursorAfterCleanup": after_cleanup.cursor,
        "inputTickBefore": input_before, "inputTickAfter": input_after,
        "inputTickAfterCleanup": input_after_cleanup,
        "independentForegroundPreserved": observation.foreground_preserved,
        "independentCursorPreserved": observation.cursor_preserved,
        "minimizedAfterResolve": minimized_after_resolve,
        "minimizedAfterPresent": minimized_after_present,
        "minimizedAfterAbsent": minimized_after_absent,
        "windowPresentAfterCleanup": window_present_after_cleanup,
        "strictSessionAcceptancePerformed": false,
        "realApplicationAcceptancePerformed": false,
        "frameFreshnessVerified": false,
        "inputDispatchPerformed": false,
    }));
    for result in [&resolve, &present, &absent] {
        assert_eq!(result["ok"], json!(false));
        assert_eq!(result["error"]["code"], json!("validation_failed"));
        for (key, value) in expected.as_object().unwrap() {
            assert_eq!(result["evidence"].get(key), Some(value), "{case}/{key}");
        }
        if expected.get("templatePngStage").is_none() {
            assert!(result["evidence"].get("templatePngStage").is_none());
        }
        assert_eq!(result["evidence"]["captureRoute"], json!("none"));
        assert_eq!(result["evidence"]["observationStatus"], json!("unavailable"));
        for key in [
            "captureAttempted", "captureProduced", "captureReliable",
            "minimizedWakeAttempted", "minimizedWakeApplied", "dispatched",
            "observationCompleted", "intrusiveFallbackRequired", "verified",
        ] {
            assert_eq!(result["evidence"][key], json!(false), "{key}");
        }
        assert!(!result.contains_key("data"));
    }
    for result in [&present, &absent] {
        assert_eq!(result["evidence"]["matched"], json!(false));
        assert_eq!(result["evidence"]["conditionVerified"], json!(false));
        assert_eq!(result["evidence"]["attempts"], json!(1));
    }
    assert!(minimized_after_resolve && minimized_after_present && minimized_after_absent);
    assert!(!window_present_after_cleanup);
}

fn assert_print_fixture_host(context: DPI_AWARENESS_CONTEXT) {
    assert!(
        unsafe { AreDpiAwarenessContextsEqual(GetThreadDpiAwarenessContext(), context) }.as_bool()
    );
}

fn record_print_session(before: SessionSnapshot, details: &mut JsonObject) {
    let after = SessionSnapshot::capture();
    let mut observation = JsonObject::new();
    after
        .observation_since(before)
        .attach(&mut observation, true);
    observation.insert("foregroundBefore".to_string(), json!(before.foreground));
    observation.insert("foregroundAfter".to_string(), json!(after.foreground));
    observation.insert("cursorBefore".to_string(), json!(before.cursor));
    observation.insert("cursorAfter".to_string(), json!(after.cursor));
    details.insert("fixtureSessionObservation".to_string(), json!(observation));
    details.insert("strictSessionAcceptancePerformed".to_string(), json!(false));
    details.insert(
        "fixtureWmPrintCalls".to_string(),
        json!(PRINT_WINDOW_CALLS.load(Ordering::SeqCst)),
    );
    eprintln!("print_window_fixture={}", json!(details));
}

fn print_marker_centers(hwnd: HWND) -> ((i32, i32), (i32, i32)) {
    let _receiver = PrintFixtureDpi::enter(unsafe { GetWindowDpiAwarenessContext(hwnd) });
    let mut client = RECT::default();
    unsafe { GetClientRect(hwnd, &mut client) }.unwrap();
    let project = |x, y| {
        let mut point = POINT { x, y };
        assert!(unsafe { ClientToScreen(hwnd, &mut point) }.as_bool());
        assert!(
            unsafe { LogicalToPhysicalPointForPerMonitorDPI(Some(hwnd), &mut point) }.as_bool()
        );
        (point.x, point.y)
    };
    (
        project(38, 70),
        project(client.right - 2, client.bottom - 2),
    )
}

fn print_pixel_at_screen(rgba: &[u8], width: u32, origin: (i32, i32), point: (i32, i32)) -> &[u8] {
    let x = u32::try_from(point.0 - origin.0).unwrap();
    let y = u32::try_from(point.1 - origin.1).unwrap();
    assert!(x < width);
    let offset = ((y * width + x) * 4) as usize;
    &rgba[offset..offset + 4]
}

fn first_print_marker(rgba: &[u8], width: u32, color: [u8; 4]) -> Option<(i32, i32)> {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .position(|pixel| *pixel == color)
        .map(|index| {
            (
                (index % width as usize) as i32,
                (index / width as usize) as i32,
            )
        })
}

fn print_color_bounds(rgba: &[u8], width: u32, color: [u8; 4]) -> serde_json::Value {
    let mut bounds: Option<(usize, usize, usize, usize, usize)> = None;
    for (index, pixel) in rgba.as_chunks::<4>().0.iter().enumerate() {
        if *pixel != color {
            continue;
        }
        let (x, y) = (index % width as usize, index / width as usize);
        bounds = Some(match bounds {
            Some((left, top, right, bottom, count)) => (
                left.min(x),
                top.min(y),
                right.max(x),
                bottom.max(y),
                count + 1,
            ),
            None => (x, y, x, y, 1),
        });
    }
    match bounds {
        Some((left, top, right, bottom, count)) => json!({
            "left": left, "top": top, "width": right - left + 1, "height": bottom - top + 1,
            "pixels": count,
        }),
        None => serde_json::Value::Null,
    }
}

fn print_native_geometry(hwnd: HWND) -> serde_json::Value {
    let context = unsafe { GetWindowDpiAwarenessContext(hwnd) };
    let _receiver = PrintFixtureDpi::enter(context);
    let mut outer = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut outer) }.unwrap();
    let mut point = POINT { x: 38, y: 70 };
    assert!(unsafe { ClientToScreen(hwnd, &mut point) }.as_bool());
    json!({
        "outer": { "left": outer.left, "top": outer.top, "width": outer.right - outer.left, "height": outer.bottom - outer.top },
        "markerNativeScreen": { "x": point.x, "y": point.y },
        "contextMatched": unsafe { AreDpiAwarenessContextsEqual(GetThreadDpiAwarenessContext(), context) }.as_bool(),
    })
}

fn assert_print_worker_completed(evidence: &JsonObject) {
    let worker = &evidence["printWindowWorker"];
    for key in [
        "workerRequestSubmitted", "workerReplyHeaderParsed",
        "workerReplyReceived", "workerReplyCompleted",
        "workerIpcEofObserved",
        "workerExitObserved", "ioCompleted", "ipcHandlesReleased",
    ] {
        assert_eq!(worker[key], json!(true), "printWindowWorker.{key}");
    }
    for key in [
        "workerTerminationAttempted", "cleanupPending", "pendingProcessRetained",
        "resourceReleaseVerified", "dispatched", "verified", "systemInputDispatched",
    ] {
        assert_eq!(worker[key], json!(false), "printWindowWorker.{key}");
    }
    let desktop = &worker["desktop"];
    assert_eq!(desktop["bindingVerified"], json!(true));
    assert_eq!(desktop["cleanupCompleted"], json!(true));
    assert_eq!(desktop["desktopSwitchAttempted"], json!(false));
    assert_eq!(desktop["threadDesktopName"], desktop["expectedDesktopName"]);
    assert_eq!(worker["workerProgressScope"], json!("worker_reported_program_boundary"));
    assert_eq!(worker["workerProgressLimit"], json!(8));
    assert_eq!(worker["workerProgressCount"], json!(7));
    assert_eq!(worker["workerLastStage"], json!("frame_readback"));
    assert_eq!(worker["workerLastStageSequence"], json!(7));
    assert!(worker["workerLastStageElapsedMs"].as_u64().is_some());
}

#[test]
fn print_window_worker_reports_full_content_capture_while_owner_messages_are_paused() {
    PRINT_OWNER_PAUSED.store(false, Ordering::Release);
    PRINT_OWNER_RELEASE.store(false, Ordering::Release);
    PRINT_OWNER_RETURNED.store(false, Ordering::Release);
    PRINT_OWNER_PAUSE_EXPIRED.store(false, Ordering::Release);
    let (_class, window, _, _, visible) = print_fixture_with_proc(
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, Some(paused_print_owner_proc),
    );
    let (marker_center, edge_center) = print_marker_centers(window.0);
    // Release before the window guard joins its owner, including assertion unwinding.
    let release = PrintOwnerRelease;
    unsafe { PostMessageW(Some(window.0), PAUSE_PRINT_OWNER, WPARAM(0), LPARAM(0)) }.unwrap();
    let ready_deadline = Instant::now() + Duration::from_secs(3);
    while !PRINT_OWNER_PAUSED.load(Ordering::Acquire) {
        assert!(Instant::now() < ready_deadline, "Owned target did not enter its pause.");
        std::thread::sleep(Duration::from_millis(2));
    }
    let before = SessionSnapshot::capture();
    let print_calls_before = PRINT_WINDOW_CALLS.load(Ordering::SeqCst);
    let started = Instant::now();
    let result = capture_window_rgba_from_wgc_result(
        (window.0, TargetIdentity::capture(window.0).unwrap()), visible, Err("controlled WGC unavailable".to_string().into()),
        NativeCleanupReport::default(), FrameByteBudget::default(),
    );
    let elapsed_ms = started.elapsed().as_millis();
    let after = SessionSnapshot::capture();
    let print_calls_after = PRINT_WINDOW_CALLS.load(Ordering::SeqCst);
    let owner_remained_paused = !PRINT_OWNER_RETURNED.load(Ordering::Acquire);
    drop(release);
    let return_deadline = Instant::now() + Duration::from_secs(3);
    while !PRINT_OWNER_RETURNED.load(Ordering::Acquire) {
        assert!(Instant::now() < return_deadline, "Owned target did not acknowledge release.");
        std::thread::sleep(Duration::from_millis(2));
    }
    let raw_hwnd = window.0;
    drop(window);
    let window_present_after_cleanup = unsafe {
        windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(raw_hwnd))
    }.as_bool();
    let mut session = JsonObject::new();
    after.observation_since(before).attach(&mut session, true);
    session.insert("foregroundBefore".to_string(), json!(before.foreground));
    session.insert("foregroundAfter".to_string(), json!(after.foreground));
    session.insert("cursorBefore".to_string(), json!(before.cursor));
    session.insert("cursorAfter".to_string(), json!(after.cursor));
    let capture = result.as_ref().map(InMemoryFrame::capture_evidence)
        .unwrap_or_else(|error| error.payload.clone());
    let marker_observation = result.as_ref().ok().map(|frame| {
        let marker = print_pixel_at_screen(&frame.rgba, frame.width, (frame.left, frame.top), marker_center);
        let edge = print_pixel_at_screen(&frame.rgba, frame.width, (frame.left, frame.top), edge_center);
        json!({
            "markerPixel":marker,"edgePixel":edge,
            "expectedMarkerResultVerified":marker == [240, 32, 16, 255] && edge == [16, 240, 32, 255],
        })
    });
    eprintln!("print-worker-paused-owner-acceptance={}", json!({
        "resultKind":if result.is_ok() {"frame"} else {"error"},
        "elapsedMs":elapsed_ms,"capture":capture,"fixtureSessionObservation":session,
        "originalError":result.as_ref().err().map(|error| json!({"code":error.code,"message":error.message})),
        "markerObservation":marker_observation,"visualChangeObserved":null,
        "ownerPausedBeforeCapture":true,"ownerRemainedPausedAtReturn":owner_remained_paused,
        "ownerReleaseAcknowledged":PRINT_OWNER_RETURNED.load(Ordering::Acquire),
        "ownerPauseExpired":PRINT_OWNER_PAUSE_EXPIRED.load(Ordering::Acquire),
        "windowPresentAfterCleanup":window_present_after_cleanup,
        "fixturePrintMessagesBefore":print_calls_before,"fixturePrintMessagesAfter":print_calls_after,
        "nativePrintWindowFlags":PW_RENDERFULLCONTENT.0,"wgcNativeCapturePerformed":false,
        "nativePrintCallBlockingVerified":false,"frameFreshnessVerified":false,
        "strictSessionAcceptancePerformed":false,"realApplicationAcceptancePerformed":false,
    }));
    assert!(owner_remained_paused);
    assert!(!PRINT_OWNER_PAUSE_EXPIRED.load(Ordering::Acquire));
    assert!(!window_present_after_cleanup);
    assert_eq!(capture["printWindowWorker"]["workerWaitMechanism"], json!("native_event_and_process"));
    let progress = &capture["printWindowWorker"];
    assert_eq!(progress["workerProgressScope"], json!("worker_reported_program_boundary"));
    assert_eq!(progress["workerProgressLimit"], json!(8));
    let progress_count = progress["workerProgressCount"].as_u64().unwrap();
    assert!(progress_count <= 8);
    if progress_count == 0 {
        for key in ["workerLastStage", "workerLastStageSequence", "workerLastStageElapsedMs"] {
            assert_eq!(progress[key], serde_json::Value::Null, "{key}");
        }
    } else {
        assert_eq!(progress["workerLastStageSequence"], json!(progress_count));
        assert!(progress["workerLastStageElapsedMs"].as_u64().is_some());
        assert!(matches!(progress["workerLastStage"].as_str(), Some(
            "target_identity_query" | "physical_geometry_query" | "native_geometry_query"
            | "frame_allocation" | "print_window_call" | "gdi_flush" | "frame_readback"
        )));
    }
    match result {
        Ok(frame) => {
            assert_print_worker_completed(&capture);
            assert_eq!(
                print_pixel_at_screen(&frame.rgba, frame.width, (frame.left, frame.top), marker_center),
                &[240, 32, 16, 255],
            );
            assert_eq!(
                print_pixel_at_screen(&frame.rgba, frame.width, (frame.left, frame.top), edge_center),
                &[16, 240, 32, 255],
            );
        }
        Err(error) => {
            assert_eq!(error.payload["degradedReason"], json!("print_window_worker_timeout"));
            assert_eq!(error.payload["captureOutputDelivered"], json!(false));
            let worker = &error.payload["printWindowWorker"];
            for key in ["workerRequestSubmitted", "workerExitObserved", "ioCompleted", "ipcHandlesReleased"] {
                assert_eq!(worker[key], json!(true), "{key}");
            }
            for key in ["cleanupPending", "pendingProcessRetained", "resourceReleaseVerified", "verified"] {
                assert_eq!(worker[key], json!(false), "{key}");
            }
            assert_eq!(worker["workerReplyReceived"], json!(false));
            assert_eq!(worker["workerReplyCompleted"], json!(false));
            assert_eq!(worker["workerIpcEofObserved"], json!(false));
        }
    }
}

#[test]
fn print_window_memory_fallback_preserves_outer_geometry_in_mixed_dpi_hosts() {
    for target_context in [
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        DPI_AWARENESS_CONTEXT_UNAWARE,
    ] {
        let (_class, window, outer, client, visible) = print_fixture(target_context);
        let (marker_center, edge_center) = print_marker_centers(window.0);
        for context in [
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            DPI_AWARENESS_CONTEXT_UNAWARE,
        ] {
            let _host = PrintFixtureDpi::enter(context);
            let before = SessionSnapshot::capture();
            let result = capture_window_rgba_from_wgc_result(
                (window.0, TargetIdentity::capture(window.0).unwrap()),
                visible,
                Err("controlled WGC unavailable".to_string().into()),
                NativeCleanupReport::default(),
                FrameByteBudget::default(),
            );
            let mut evidence = match &result {
                Ok(frame) => {
                    let mut evidence = frame.capture_evidence();
                    evidence.insert("actualBounds".to_string(), json!({
                    "left": frame.left, "top": frame.top, "width": frame.width, "height": frame.height,
                }));
                    evidence.insert(
                        "redPixelBounds".to_string(),
                        print_color_bounds(&frame.rgba, frame.width, [240, 32, 16, 255]),
                    );
                    evidence.insert(
                        "greenPixelBounds".to_string(),
                        print_color_bounds(&frame.rgba, frame.width, [16, 240, 32, 255]),
                    );
                    evidence.insert(
                        "nativeGeometry".to_string(),
                        print_native_geometry(window.0),
                    );
                    evidence.insert("expectedMarkerCenter".to_string(), json!(marker_center));
                    evidence.insert("expectedEdgeCenter".to_string(), json!(edge_center));
                    evidence
                }
                Err(error) => error.payload.clone(),
            };
            evidence.insert(
                "expectedBounds".to_string(),
                json!({
                    "left": outer.left, "top": outer.top,
                    "width": outer.right - outer.left, "height": outer.bottom - outer.top,
                }),
            );
            record_print_session(before, &mut evidence);
            let frame = result.unwrap();
            assert_print_worker_completed(&evidence);
            assert_eq!(
                evidence["printWindowSourceDimensions"]["width"],
                evidence["nativeGeometry"]["outer"]["width"]
            );
            assert_eq!(
                evidence["printWindowSourceDimensions"]["height"],
                evidence["nativeGeometry"]["outer"]["height"]
            );
            assert_eq!(
                evidence["printWindowResampled"],
                json!(
                    evidence["printWindowSourceDimensions"]["width"] != json!(frame.width)
                        || evidence["printWindowSourceDimensions"]["height"] != json!(frame.height)
                )
            );
            assert_eq!(frame.route, "print-window");
            for key in [
                "captureAttempted", "captureProduced", "captureFrameReadbackCompleted",
                "captureOutputDelivered", "printWindowFallbackAttempted",
            ] {
                assert_eq!(evidence[key], json!(true), "{key}");
            }
            assert_eq!(
                evidence["captureFrameDimensions"],
                json!({ "width": frame.width, "height": frame.height }),
            );
            assert_eq!(evidence["captureFrameByteCount"], json!(frame.rgba.len()));
            assert_eq!(frame.rgba.len(), frame.width as usize * frame.height as usize * 4);
            assert_eq!(
                frame.degraded_reason,
                Some("wgc_unavailable_used_print_window")
            );
            assert_eq!(
                frame.wgc_error.as_deref(),
                Some("controlled WGC unavailable")
            );
            if unsafe {
                AreDpiAwarenessContextsEqual(
                    target_context,
                    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
                )
            }
            .as_bool()
            {
                let marker =
                    first_print_marker(&frame.rgba, frame.width, [240, 32, 16, 255]).unwrap();
                assert_eq!(
                    (frame.left + marker.0, frame.top + marker.1),
                    (client.left + 32, client.top + 64)
                );
            }
            assert_eq!((frame.left, frame.top), (outer.left, outer.top));
            assert_eq!(
                (frame.width, frame.height),
                (
                    (outer.right - outer.left) as u32,
                    (outer.bottom - outer.top) as u32,
                )
            );
            assert_eq!(
                print_pixel_at_screen(
                    &frame.rgba,
                    frame.width,
                    (frame.left, frame.top),
                    marker_center,
                ),
                &[240, 32, 16, 255]
            );
            assert_eq!(
                print_pixel_at_screen(
                    &frame.rgba,
                    frame.width,
                    (frame.left, frame.top),
                    edge_center,
                ),
                &[16, 240, 32, 255]
            );
            assert_print_fixture_host(context);
        }
    }
}

#[test]
fn wgc_budget_failure_must_not_attempt_print_window_fallback() {
    for (budget, width, height, byte_count) in [
        (FrameByteBudget::new(16), 3, 2, 24_u64),
        (FrameByteBudget::default(), 4096, 4097, 67_125_248),
    ] {
        let exceeded = budget.validate(width, height, "wgc_frame_content_size").unwrap_err();
        let output = PrintFixturePng::new(format!(
            "wcm-wgc-budget-{}.png", crate::result::trace_id(),
        ));
        assert!(!output.0.exists());
        let memory_error = capture_window_rgba_from_wgc_result(
            synthetic_target(), normalize_capture_bounds(0, 0, 2, 2),
            Err(wgc::CaptureError::BudgetExceeded(exceeded.clone())),
            NativeCleanupReport::default(), budget,
        ).unwrap_err();
        let file_error = capture_window_background_from_wgc_result(
            synthetic_target(), normalize_capture_bounds(0, 0, 2, 2), &stable_output(&output.0),
            Err(wgc::CaptureError::BudgetExceeded(exceeded)),
            NativeCleanupReport::default(), budget,
        ).err().unwrap();
        assert!(!output.0.exists());
        for error in [memory_error, file_error] {
            assert_eq!(error.code, "budget_exceeded");
            assert_eq!(error.payload["route"], json!("wgc-d3d11"));
            assert_eq!(error.payload["captureStage"], json!("wgc_frame_content_size"));
            assert_eq!(error.payload["captureFrameDimensions"], json!({ "width": width, "height": height }));
            assert_eq!(error.payload["captureFrameByteCount"], json!(byte_count));
            assert_eq!(error.payload["captureFrameByteBudget"], json!(budget.max_bytes()));
            assert_eq!(error.payload["captureAttempted"], json!(true));
            for key in [
                "printWindowFallbackAttempted", "captureProduced",
                "captureFrameReadbackCompleted", "captureOutputDelivered",
                "overBudgetFrameAllocationAttempted",
            ] {
                assert_eq!(error.payload[key], json!(false), "{key}");
            }
        }
    }
}

fn controlled_wgc_cleanup(reject_event_removal: bool) -> NativeCleanupReport {
    let cleanup = crate::providers::winrt::NativeCleanupLog::default();
    for resource in [
        "Direct3D11CaptureFrame.Close",
        "GraphicsCaptureSession.Close",
        "Direct3D11CaptureFramePool.Close",
        "IDirect3DDevice.Close",
    ] {
        cleanup.register(resource);
        cleanup.record(resource, Ok(()));
    }
    cleanup.register("Direct3D11CaptureFramePool.RemoveFrameArrived");
    cleanup.record(
        "Direct3D11CaptureFramePool.RemoveFrameArrived",
        if reject_event_removal {
            Err(windows::core::Error::new(
                windows::Win32::Foundation::E_FAIL,
                "controlled event removal failure",
            ))
        } else {
            Ok(())
        },
    );
    cleanup.snapshot()
}

fn synthetic_target() -> VisualTarget {
    (HWND::default(), TargetIdentity { thread: 7, process: 11 })
}

fn controlled_wgc_frame() -> wgc::CapturedFrame {
    wgc::CapturedFrame {
        width: 2, height: 2, rgba: vec![255; 16],
        border_disabled: true, cursor_disabled: true,
        driver_kind: "controlled", runtime_lifetime: "controlled",
    }
}

fn controlled_applied_wake() -> BackgroundWakeOutcome {
    BackgroundWakeOutcome {
        identity_phase: crate::providers::window::WakeIdentityPhase::Readback, identity_matched: Some(true),
        was_minimized: true, still_minimized: false,
        foreground_preserved: Some(true), cursor_preserved: Some(true), applied: true, z_order_lowered: true,
        z_order_at_bottom: Some(true), z_order_above_shell: Some(false), settled_z_order: (None, None), error: None,
    }
}

#[test]
fn worker_identity_loss_keeps_attempted_print_window_route_and_wgc_error() {
    let error = worker_identity_error(None, false);
    assert!(!blocked_before_fallback(&error));
    let sample = finish_print_window_memory(
        Err(error), false, Some("controlled WGC failure".into()), controlled_wgc_cleanup(false).payload(),
        FrameByteBudget::default(),
    );
    let mut expected = None;
    let (sample, state) = checked_frame_sample(&mut expected, || Some(synthetic_target()), |_| (sample, false));
    assert!(state.is_none() && expected.is_none());
    let error = finish_memory_capture(
        sample, CaptureOptions::default(), Some(false), state, SessionObservation::default(), None,
    ).unwrap_err();
    assert_eq!(error.code, "target_not_found");
    assert_eq!(error.payload["visualTargetIdentityPhase"], "worker_before_capture");
    assert_eq!(error.payload["captureRoute"], "print-window");
    assert_eq!(error.payload["printWindowFallbackAttempted"], true);
    assert_eq!(error.payload["wgcError"], "controlled WGC failure");
    assert!(error.payload["wgcCleanup"].is_object());
    for key in ["captureReliable", "captureFrameReadbackCompleted", "captureOutputDelivered", "backgroundSafe"] {
        assert_eq!(error.payload[key], false, "{key}");
    }
}

#[test]
fn bound_frame_lost_before_fallback_preserves_wgc_progress_without_creating_a_worker() {
    let owner = synthetic_target();
    for black in [false, true] {
        let mut expected = None;
        let source = if black {
            Ok(wgc::CapturedFrame { rgba: [0, 0, 0, 255].repeat(4), ..controlled_wgc_frame() })
        } else { Err("controlled failure".to_string().into()) };
        let (result, state) = checked_frame_sample(&mut expected, || Some(owner), |target| {
            (capture_window_rgba_from_wgc_result(
                target, normalize_capture_bounds(0, 0, 2, 2), source, controlled_wgc_cleanup(false),
                FrameByteBudget::default(),
            ), false)
        });
        assert!(expected.is_none() && state.is_none());
        let error = result.unwrap_err();
        assert_eq!(error.code, "target_not_found");
        assert_eq!(error.payload["visualTargetIdentityPhase"], "before_fallback");
        assert!(error.payload["visualTargetIdentityMatched"].is_null());
        assert_eq!(error.payload["captureRoute"], "wgc-d3d11");
        assert_eq!(error.payload["captureFrameReadbackCompleted"], json!(black.then_some(true)));
        assert_eq!(error.payload["printWindowFallbackAttempted"], false);
        assert_eq!(error.payload["printWindowWorker"]["workerProcessCreationAttempted"], false);
        assert!(error.payload["wgcCleanup"].is_object());
        assert!(error.payload["wgcError"].is_string());
    }
}

#[test]
fn bound_file_stops_before_native_capture_fallback_or_output_without_overwriting_files() {
    let file = PrintFixturePng::new(format!(
        "wcm-bound-file-{}.png", crate::result::trace_id(),
    ));
    fs::write(&file.0, b"original").unwrap();
    let bounds = normalize_capture_bounds(0, 0, 2, 2);
    let budget = FrameByteBudget::default();
    for matched in [Some(false), None] {
        let output = CaptureOutput {
            region: None,
            destination: CaptureDestination::File(&file.0), target_matches: &|| matched, defer_commit: false, pending_path: RefCell::new(None),
        };
        let early = capture_window_background(synthetic_target(), bounds, false, &output).err().unwrap();
        assert_eq!(early.payload["visualTargetIdentityPhase"], "before_capture");
        assert_eq!(early.payload["captureAttempted"], false);
        let fallback = capture_window_background_from_wgc_result(
            synthetic_target(), bounds, &output, Err("controlled failure".to_string().into()),
            controlled_wgc_cleanup(false), budget,
        ).err().unwrap();
        assert_eq!(fallback.payload["visualTargetIdentityPhase"], "before_fallback");
        assert_eq!(fallback.payload["captureRoute"], "wgc-d3d11");
        assert_eq!(fallback.payload["printWindowFallbackAttempted"], false);
        assert_eq!(fallback.payload["wgcError"], "controlled failure");
        assert!(fallback.payload["captureFrameReadbackCompleted"].is_null());
        let wgc = capture_window_background_from_wgc_result(
            synthetic_target(), bounds, &output, Ok(controlled_wgc_frame()), controlled_wgc_cleanup(false), budget,
        ).err().unwrap();
        let print = write_print_window_frame(
            &output, PrintWindowFrame {
                bounds, source_dimensions: (2, 2), rgba: vec![255; 16], all_black: false, worker: None,
            }, false, Some("controlled failure".into()), controlled_wgc_cleanup(false).payload(), budget,
        ).err().unwrap();
        let mut progress = JsonObject::new();
        mark_capture_not_attempted(&mut progress);
        let placeholder = write_placeholder_png(&output, &mut progress, "minimized_no_frame").unwrap_err();
        assert_eq!(placeholder.payload["pngPlaceholderReason"], "minimized_no_frame");
        for (error, route) in [(wgc, "wgc-d3d11"), (print, "print-window"), (placeholder, "none")] {
            let (result, state) = check_file_sample(Err(error), Some(false), &output);
            let error = result.unwrap_err();
            assert_eq!(state, None);
            assert_eq!(error.code, "target_not_found");
            assert_eq!(error.payload["visualTargetIdentityMatched"], json!(matched));
            assert_eq!(error.payload["visualTargetIdentityPhase"], "before_output");
            assert_eq!(error.payload["captureRoute"], route);
            assert_eq!(error.payload["captureFrameReadbackCompleted"], route != "none");
            assert_eq!(error.payload["printWindowFallbackAttempted"], route == "print-window");
            for key in ["backgroundSafe", "captureReliable", "captureOutputCompleted", "captureOutputDelivered"] {
                assert_eq!(error.payload[key], false, "{key}");
            }
        }
        assert_eq!(fs::read(&file.0).unwrap(), b"original");
    }
}

#[test]
fn file_final_check_preserves_original_identity_failure_when_state_unavailable() {
    let output = CaptureOutput {
        region: None,
        destination: CaptureDestination::File(Path::new("controlled.png")),
        target_matches: &|| panic!("A failed target identity must not be sampled again"),
        defer_commit: true, pending_path: RefCell::new(None),
    };
    for phase in ["before_capture", "before_fallback", "before_output"] {
        for minimized in [Some(false), None] {
            let mut payload = JsonObject::new();
            mark_capture_not_attempted(&mut payload);
            payload.insert("captureOutputCompleted".into(), json!(false));
            let original = frame_identity_error(payload, phase, None);
            let expected = original.clone();
            let (result, state) = check_file_sample(Err(original), minimized, &output);
            let error = result.unwrap_err();
            assert_eq!(state, None);
            assert_eq!(error.code, expected.code);
            assert_eq!(error.message, expected.message);
            assert_eq!(error.payload, expected.payload);
            assert!(output.staged_path().is_none());
        }
    }
}

#[test]
fn bound_file_final_check_preserves_written_png_or_original_failure_and_wake() {
    let captured = json!({
        "route":"wgc-d3d11", "captureOutputCompleted":true, "captureOutputDelivered":true,
        "path":"controlled.png", "captureReliable":true, "backgroundSafe":true, "pngSha256":"internal",
    }).as_object().unwrap().clone();
    let always_matches = || Some(true);
    let output = CaptureOutput {
        region: None,
        destination: CaptureDestination::File(Path::new("controlled.png")), target_matches: &always_matches, defer_commit: true,
        pending_path: RefCell::new(None),
    };
    let (ok, state) = check_file_sample(Ok(captured.clone()), Some(false), &output);
    assert_eq!(ok.unwrap(), captured);
    assert_eq!(state, Some(false));
    for failed in [false, true] {
        let sample = if failed {
            Err(capture_preflight_error("window_geometry_unavailable", "no bounds"))
        } else { Ok(captured.clone()) };
        let never_matches = || Some(false);
        let output = CaptureOutput {
            region: None,
            destination: CaptureDestination::File(Path::new("controlled.png")), target_matches: &never_matches, defer_commit: true,
            pending_path: RefCell::new(None),
        };
        let (result, state) = check_file_sample(sample, Some(false), &output);
        let receipt = finish_file_capture(
            result, CaptureOptions { minimized_strategy: MinimizedStrategy::BackgroundWake, capture_cursor: false },
            Some(true), state, SessionObservation { foreground_preserved: Some(true), cursor_preserved: None },
            Some(controlled_applied_wake()),
        ).unwrap_err().payload;
        assert_eq!(receipt["visualTargetIdentityPhase"], "after_capture");
        assert!(!receipt.contains_key("pngSha256"));
        assert_eq!(receipt["degradedReason"], "visual_target_identity_changed");
        assert_eq!(receipt["minimizedWakeApplied"], true);
        assert_eq!(receipt["foregroundPreserved"], true);
        for key in ["cursorPreserved", "windowMinimizedAfter", "windowStateChanged", "visualChangeObserved"] {
            assert!(receipt[key].is_null(), "{key}");
        }
        for key in ["dispatched", "verified", "backgroundSafe", "captureReliable", "captureOutputDelivered"] {
            assert_eq!(receipt[key], false, "{key}");
        }
        if failed {
            assert_eq!(receipt["captureError"]["message"], "no bounds");
            assert_eq!(receipt["captureDegradedReason"], "window_geometry_unavailable");
        } else {
            assert_eq!(receipt["path"], "controlled.png");
            assert_eq!(receipt["captureOutputCompleted"], true);
        }
    }
}

#[test]
fn deferred_file_output_preserves_original_until_final_identity_check() {
    use std::cell::Cell;

    let file = deferred_output_fixture("wcm-deferred-output");
    fs::write(&file.0, b"original").unwrap();
    let matched = Cell::new(Some(true));
    let matches = || matched.get();
    let output = CaptureOutput {
        region: None,
        destination: CaptureDestination::File(&file.0), target_matches: &matches, defer_commit: true, pending_path: RefCell::new(None),
    };

    let digest = output.write(2, 2, &[255; 16]).unwrap();
    let staged = output.staged_path().unwrap();
    assert_ne!(staged, file.0);
    assert!(staged.exists());
    assert_eq!(fs::read(&file.0).unwrap(), b"original");
    let mut receipt = JsonObject::new();
    receipt.insert("pngSha256".into(), json!(digest));
    let (failed, state) = {
        matched.set(Some(false));
        check_file_sample(Ok(receipt), Some(false), &output)
    };
    let error = failed.unwrap_err();
    assert_eq!(state, None);
    assert_eq!(error.payload["visualTargetIdentityPhase"], "after_capture");
    assert_eq!(error.payload["degradedReason"], "visual_target_identity_changed");
    assert_eq!(error.payload["captureOutputDelivered"], false);
    assert!(!error.payload.contains_key("pngSha256"));
    assert_eq!(fs::read(&file.0).unwrap(), b"original");
    assert!(!staged.exists());
}

#[test]
fn deferred_file_output_rejects_unavailable_final_minimized_state() {
    let file = deferred_output_fixture("wcm-deferred-minimized-unavailable");
    fs::write(&file.0, b"original").unwrap();
    let matches = || Some(true);
    let output = CaptureOutput {
        region: None,
        destination: CaptureDestination::File(&file.0), target_matches: &matches, defer_commit: true, pending_path: RefCell::new(None),
    };

    let digest = output.write(2, 2, &[255; 16]).unwrap();
    let staged = output.staged_path().unwrap();
    let mut receipt = JsonObject::new();
    receipt.insert("captureOutputCompleted".into(), json!(true));
    receipt.insert("captureOutputDelivered".into(), json!(true));
    receipt.insert("pngSha256".into(), json!(digest));
    let (result, state) = check_file_sample(Ok(receipt), None, &output);
    let error = result.unwrap_err();

    assert_eq!(state, None);
    assert_eq!(error.code, "target_not_found");
    assert_eq!(error.payload["visualTargetIdentityMatched"], json!(null));
    assert_eq!(error.payload["visualTargetIdentityPhase"], "after_capture");
    assert_eq!(error.payload["degradedReason"], "visual_target_identity_unavailable");
    assert_eq!(error.payload["captureOutputDelivered"], false);
    assert!(!error.payload.contains_key("pngSha256"));
    assert_eq!(fs::read(&file.0).unwrap(), b"original");
    assert!(!staged.exists());
}

#[test]
fn deferred_file_output_replaces_target_only_after_final_identity_check() {
    let file = deferred_output_fixture("wcm-deferred-commit");
    fs::write(&file.0, b"original").unwrap();
    let matches = || Some(true);
    let output = CaptureOutput {
        region: None,
        destination: CaptureDestination::File(&file.0), target_matches: &matches, defer_commit: true, pending_path: RefCell::new(None),
    };

    let digest = output.write(2, 2, &[255; 16]).unwrap();
    let staged = output.staged_path().unwrap();
    assert_eq!(fs::read(&file.0).unwrap(), b"original");
    let mut receipt = JsonObject::new();
    receipt.insert("pngSha256".into(), json!(digest));
    let (saved, state) = check_file_sample(Ok(receipt), Some(false), &output);

    assert!(saved.is_ok());
    assert_eq!(state, Some(false));
    assert_eq!(&fs::read(&file.0).unwrap()[..8], b"\x89PNG\r\n\x1a\n");
    assert!(!staged.exists());
}

#[test]
fn deferred_file_output_preserves_target_when_metadata_or_encoding_fails() {
    let file = deferred_output_fixture("wcm-deferred-failure");
    fs::write(&file.0, b"original").unwrap();
    let matches = || Some(true);
    let output = CaptureOutput {
        region: None,
        destination: CaptureDestination::File(&file.0), target_matches: &matches, defer_commit: true, pending_path: RefCell::new(None),
    };

    assert!(output.write(2, 2, &[255; 4]).is_err());
    assert!(output.staged_path().is_none());
    assert_eq!(fs::read(&file.0).unwrap(), b"original");

    output.write(2, 2, &[255; 16]).unwrap();
    let staged = output.staged_path().unwrap();
    fs::remove_file(&staged).unwrap();
    let metadata_error = read_png_metadata(&staged, JsonObject::new()).unwrap_err();
    let (result, _) = check_file_sample(Err(metadata_error), Some(false), &output);
    assert!(result.is_err());
    assert_eq!(fs::read(&file.0).unwrap(), b"original");
    assert!(!staged.exists());
}

#[test]
fn deferred_file_output_preserves_locked_target_when_commit_fails() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;

    let file = deferred_output_fixture("wcm-deferred-locked");
    fs::write(&file.0, b"original").unwrap();
    let matches = || Some(true);
    let output = CaptureOutput {
        region: None,
        destination: CaptureDestination::File(&file.0), target_matches: &matches, defer_commit: true, pending_path: RefCell::new(None),
    };
    let digest = output.write(2, 2, &[255; 16]).unwrap();
    let staged = output.staged_path().unwrap();
    let locked = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).open(&file.0).unwrap();
    let receipt = json!({
        "ok":true, "captureOutputCompleted":true, "captureOutputDelivered":true, "pngSha256":digest,
    }).as_object().unwrap().clone();
    let (result, state) = check_file_sample(Ok(receipt), Some(false), &output);
    let error = result.unwrap_err();
    assert_eq!(state, Some(false));
    assert_eq!(error.payload["ok"], false);
    assert_eq!(error.payload["captureStage"], "output_commit");
    assert_eq!(error.payload["captureOutputDelivered"], false);
    assert!(!error.payload.contains_key("pngSha256"));
    assert_eq!(fs::read(&file.0).unwrap(), b"original");
    assert!(!staged.exists());
    drop(locked);
}

fn deferred_output_fixture(prefix: &str) -> PrintFixturePng {
    PrintFixturePng::new(format!(
        "{prefix}-{}.png",
        crate::result::trace_id(),
    ))
}

#[test]
fn bound_frame_rejects_replaced_targets_without_capture_or_rebinding() {
    use crate::providers::window::TargetIdentity;
    let owner = (HWND::default(), TargetIdentity { thread: 7, process: 11 });
    let mut expected = None;
    let (missing, state) = checked_frame_sample(&mut expected, || None, |_| unreachable!());
    assert_eq!(missing.unwrap_err().payload["visualTargetIdentityPhase"], "before_baseline");
    assert_eq!(state, None);
    for _ in 0..2 {
        let (sample, state) = checked_frame_sample(&mut expected, || Some(owner), |(hwnd, bound)| {
            assert_eq!(hwnd, owner.0);
            assert!(bound == owner.1);
            (capture_window_rgba_from_wgc_result(
                (hwnd, bound), normalize_capture_bounds(20, 30, 22, 32), Ok(controlled_wgc_frame()),
                controlled_wgc_cleanup(false), FrameByteBudget::default(),
            ), false)
        });
        assert!(sample.is_ok() && expected == Some(owner.into()));
        assert_eq!(state, Some(false));
    }
    for observed in [None, Some((owner.0, TargetIdentity { thread: 8, ..owner.1 })),
        Some((owner.0, TargetIdentity { process: 12, ..owner.1 }))] {
        let (sample, state) = checked_frame_sample(&mut expected, || observed, |_| unreachable!());
        let error = sample.unwrap_err();
        assert_eq!(error.code, "target_not_found");
        assert_eq!(error.payload["visualTargetIdentityPhase"], "before_followup");
        assert_eq!(error.payload["visualTargetIdentityMatched"], json!(observed.map(|_| false)));
        assert_eq!(error.payload["captureAttempted"], false);
        assert_eq!(expected, Some(owner.into()));
        assert_eq!(state, None);
    }
}

#[test]
fn bound_frame_discards_untrusted_readback_and_retains_capture_errors() {
    use crate::providers::window::TargetIdentity;
    let owner = (HWND::default(), TargetIdentity { thread: 7, process: 11 });
    for initial in [None, Some(owner.into())] {
        for failed in [false, true] {
            let mut expected = initial;
            let mut samples = [Some(owner), None].into_iter();
            let (sample, state) = checked_frame_sample(&mut expected, || samples.next().unwrap(), |(hwnd, bound)| {
                assert!(bound == owner.1);
                let result = if failed {
                    Err(capture_preflight_error("empty_window_bounds", "Window has empty bounds"))
                } else {
                    capture_window_rgba_from_wgc_result(
                        (hwnd, bound), normalize_capture_bounds(20, 30, 22, 32), Ok(controlled_wgc_frame()),
                        controlled_wgc_cleanup(false), FrameByteBudget::default(),
                    )
                };
                (result, false)
            });
            assert!(expected == initial);
            let error = finish_memory_capture(
                sample, CaptureOptions { minimized_strategy: MinimizedStrategy::BackgroundWake, capture_cursor: false },
                Some(true), state, SessionObservation { foreground_preserved: Some(true), cursor_preserved: Some(false) },
                Some(controlled_applied_wake()),
            ).unwrap_err();
            let receipt = error.payload;
            assert_eq!(receipt["visualTargetIdentityPhase"], if initial.is_none() { "after_baseline" } else { "after_followup" });
            assert_eq!(receipt["degradedReason"], "visual_target_identity_unavailable");
            assert_eq!(receipt["foregroundPreserved"], true);
            assert_eq!(receipt["cursorPreserved"], false);
            assert_eq!(receipt["minimizedWakeApplied"], true);
            for key in ["windowMinimizedAfter", "windowStateChanged", "visualTargetIdentityMatched"] {
                assert!(receipt[key].is_null());
            }
            for key in ["captureReliable", "captureOutputDelivered", "backgroundSafe", "observationCompleted"] {
                assert_eq!(receipt[key], false);
            }
            assert_eq!(receipt["captureProduced"], !failed);
            if failed {
                assert_eq!(receipt["captureError"]["code"], "provider_unavailable");
                assert_eq!(receipt["captureDegradedReason"], "empty_window_bounds");
            } else {
                assert_eq!(receipt["captureRoute"], "wgc-d3d11");
                assert_eq!(receipt["captureFrameReadbackCompleted"], true);
            }
        }
    }
}

#[test]
fn memory_capture_keeps_applied_wake_separate_from_final_minimized_samples() {
    for minimized_after in [Some(false), Some(true), None] {
        let frame = capture_window_rgba_from_wgc_result(
            synthetic_target(), normalize_capture_bounds(20, 30, 22, 32),
            Ok(controlled_wgc_frame()), controlled_wgc_cleanup(false), FrameByteBudget::default(),
        ).unwrap();
        let frame = finish_memory_capture(
            Ok(frame),
            CaptureOptions { minimized_strategy: MinimizedStrategy::BackgroundWake, capture_cursor: false },
            Some(true), minimized_after,
            SessionObservation { foreground_preserved: Some(true), cursor_preserved: Some(true) },
            Some(controlled_applied_wake()),
        ).unwrap();
        let evidence = frame.capture_evidence();
        assert_eq!(evidence["minimizedStrategy"], json!("background_wake"));
        assert_eq!(evidence["minimizedWakeAttempted"], json!(true));
        assert_eq!(evidence["minimizedWakeApplied"], json!(true));
        assert_eq!(evidence["wokeFromMinimized"], json!(true));
        assert_eq!(evidence["windowMinimizedBefore"], json!(true));
        assert_eq!(evidence["windowMinimizedAfter"], json!(minimized_after));
        assert_eq!(evidence["windowStateChanged"], json!(minimized_after.map(|after| !after)));
        assert_eq!(evidence["wakeZOrderAtBottom"], json!(true));
        assert_eq!(evidence["backgroundSafe"], json!(true));
        assert_eq!(evidence["wgcCleanup"]["apiAcknowledged"], json!(true));
        assert_eq!(evidence["wgcCleanup"]["resourceReleaseVerified"], json!(false));
        assert_eq!(evidence["captureFrameByteBudget"], json!(FrameByteBudget::default().max_bytes()));
    }
}

#[test]
fn memory_capture_failure_preserves_wake_native_budget_and_unsafe_evidence() {
    let bounds = normalize_capture_bounds(20, 30, 22, 32);
    let native_error = capture_window_rgba_from_wgc_result(
        synthetic_target(), bounds, Err("controlled native failure after wake".to_string().into()),
        controlled_wgc_cleanup(true), FrameByteBudget::default(),
    ).unwrap_err();
    let budget = FrameByteBudget::default();
    let budget_error = capture_window_rgba_from_wgc_result(
        synthetic_target(), bounds,
        Err(wgc::CaptureError::BudgetExceeded(
            budget.validate(4096, 4097, "wgc_frame_content_size").unwrap_err(),
        )),
        controlled_wgc_cleanup(true), budget,
    ).unwrap_err();
    for original in [native_error, budget_error] {
        for (foreground, cursor, wake_foreground) in [
            (None, Some(true), Some(true)),
            (Some(true), Some(false), Some(true)),
            (Some(true), Some(true), None),
        ] {
            let mut wake = controlled_applied_wake();
            wake.foreground_preserved = wake_foreground;
            wake.error = Some("controlled wake diagnostic".to_string());
            let error = finish_memory_capture(
                Err(original.clone()),
                CaptureOptions { minimized_strategy: MinimizedStrategy::BackgroundWake, capture_cursor: false },
                Some(true), None,
                SessionObservation { foreground_preserved: foreground, cursor_preserved: cursor },
                Some(wake),
            ).unwrap_err();
            assert_eq!(error.code, original.code);
            assert_eq!(error.message, original.message);
            for (key, value) in &original.payload {
                assert_eq!(error.payload.get(key), Some(value), "{key}");
            }
            assert_eq!(error.payload["minimizedStrategy"], json!("background_wake"));
            assert_eq!(error.payload["minimizedWakeApplied"], json!(true));
            assert_eq!(error.payload["wokeFromMinimized"], json!(true));
            assert_eq!(error.payload["windowStateChanged"], serde_json::Value::Null);
            assert_eq!(error.payload["wakeError"], json!("controlled wake diagnostic"));
            assert_eq!(error.payload["foregroundPreserved"], json!(foreground));
            assert_eq!(error.payload["cursorPreserved"], json!(cursor));
            assert_eq!(error.payload["backgroundSafe"], json!(false));
            assert_eq!(error.payload["observationCompleted"], json!(false));
            assert_eq!(error.payload["captureOutputDelivered"], json!(false));
            assert_eq!(error.payload["printWindowFallbackAttempted"], json!(false));
            assert_eq!(error.payload["captureFrameByteBudget"], json!(budget.max_bytes()));
        }
    }
}

#[test]
fn live_minimized_memory_capture_requires_explicit_wake_and_records_actual_state() {
    let (_class, window, _, _, _) = print_fixture(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let hash = crate::providers::window::hash_handle_from_hwnd(window.0);
    unsafe { let _ = ShowWindow(window.0, SW_SHOWMINNOACTIVE); }
    assert!(unsafe { IsIconic(window.0) }.as_bool());
    let print_calls = PRINT_WINDOW_CALLS.load(Ordering::SeqCst);
    let report_only = capture_window_rgba(&hash).unwrap_err();
    println!("report_only: {}", json!(report_only.payload));
    assert_eq!(report_only.payload["route"], json!("none"));
    assert_eq!(report_only.payload["minimizedStrategy"], json!("report_only"));
    assert_eq!(report_only.payload["captureAttempted"], json!(false));
    assert_eq!(report_only.payload["captureProduced"], json!(false));
    assert_eq!(report_only.payload["printWindowFallbackAttempted"], json!(false));
    assert_eq!(report_only.payload["minimizedWakeAttempted"], json!(false));
    assert_eq!(report_only.payload["minimizedWakeApplied"], json!(false));
    assert_eq!(report_only.payload["windowMinimizedBefore"], json!(true));
    assert_eq!(report_only.payload["windowMinimizedAfter"], json!(true));
    assert_eq!(report_only.payload["windowStateChanged"], json!(false));
    assert_eq!(PRINT_WINDOW_CALLS.load(Ordering::SeqCst), print_calls);
    assert!(unsafe { IsIconic(window.0) }.as_bool());

    let before = SessionSnapshot::capture();
    let result = capture_window_rgba_with_options(
        &hash,
        CaptureOptions { minimized_strategy: MinimizedStrategy::BackgroundWake, capture_cursor: false },
    );
    let external = SessionSnapshot::capture().observation_since(before);
    let minimized_after = unsafe { IsIconic(window.0) }.as_bool();
    println!("background_wake: {}", json!({
        "capture": result.as_ref().map(InMemoryFrame::capture_evidence)
            .unwrap_or_else(|error| error.payload.clone()),
        "independentMinimizedAfter": minimized_after,
        "independentForegroundPreserved": external.foreground_preserved,
        "independentCursorPreserved": external.cursor_preserved,
        "strictSessionAcceptancePerformed": false,
        "realApplicationAcceptancePerformed": false,
        "frameFreshnessVerified": false,
    }));
    let frame = result.unwrap();
    let evidence = frame.capture_evidence();
    assert!(!minimized_after);
    assert_eq!(evidence["minimizedWakeApplied"], json!(true));
    assert_eq!(evidence["wokeFromMinimized"], json!(true));
    assert_eq!(evidence["windowMinimizedBefore"], json!(true));
    assert_eq!(evidence["windowMinimizedAfter"], json!(false));
    assert_eq!(evidence["windowStateChanged"], json!(true));
    assert_eq!(evidence["captureReliable"], json!(true));
    assert_eq!(evidence["wakeForegroundPreserved"], json!(true));
    assert!(matches!(frame.route, "wgc-d3d11" | "print-window"));
    assert!(frame.rgba.as_chunks::<4>().0.contains(&[240, 32, 16, 255]));
    if evidence["foregroundPreserved"] != json!(true)
        || evidence["cursorPreserved"] != json!(true)
    {
        assert_eq!(evidence["backgroundSafe"], json!(false));
    }
    assert_eq!(evidence["wgcCleanup"]["resourceReleaseVerified"], json!(false));
}

fn print_fixture_marker_base64() -> String {
    use base64::Engine as _;

    // Encode the known paint color, not pixels read from the target.
    let template_rgba = [240_u8, 32, 16, 255].repeat(12 * 12);
    let mut template_png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut template_png, 12, 12);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&template_rgba).unwrap();
        writer.finish().unwrap();
    }
    base64::engine::general_purpose::STANDARD.encode(template_png)
}

#[test]
fn live_workflow_window_capture_preserves_minimized_fixture() {
    let _host = PrintFixtureDpi::enter(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let (class, window, _, _, _) = print_fixture(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let _ = unsafe { ShowWindow(window.0, SW_SHOWMINNOACTIVE) };
    assert!(unsafe { IsIconic(window.0) }.as_bool());
    let print_calls = PRINT_WINDOW_CALLS.load(Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("wcm-workflow-capture-{}", crate::trace_id()));
    fs::create_dir(&dir).unwrap();
    let mut env = crate::types::RuntimeEnv::new();
    env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into());
    env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.display().to_string());
    let runtime = crate::runtime::Runtime::new(env);
    let mut args = json!({"idempotencyKey":"capture-fixture", "steps":[
        {"tool":"window.list", "arguments":{
            "processId":std::process::id(), "includeUntitled":true,
            "className":String::from_utf16(&class.0[..class.0.len()-1]).unwrap()
        }},
        {"tool":"screenshot.capture", "windowFromStep":0}
    ]});
    let first = runtime.run_tool("workflow.run", &args);
    assert_eq!(first["ok"], true, "{first:?}");
    args["replayOnly"] = json!(true);
    let replay = runtime.run_tool("workflow.run", &args);
    let folder = dir.join("screenshots");
    let path = fs::read_dir(&folder).unwrap().next().unwrap().unwrap().path();
    let bytes = fs::read(&path).unwrap();
    fs::remove_file(&path).unwrap();
    fs::remove_dir(&folder).unwrap(); // Replay must not create a second file.
    fs::remove_file(crate::audit::audit_log_path(runtime.env())).unwrap();
    fs::remove_dir(&dir).unwrap();

    assert!(unsafe { IsIconic(window.0) }.as_bool());
    assert_eq!(PRINT_WINDOW_CALLS.load(Ordering::SeqCst), print_calls);
    assert_eq!(first["evidence"]["stepsRun"], 2);
    let receipts = &first["evidence"]["stepReceipts"];
    assert_eq!(receipts["0"]["windowBindingSatisfied"], true);
    assert_eq!(receipts["1"]["windowFromStep"], 0);
    assert_eq!(receipts["1"]["result"]["evidence"]["captureAttempted"], false);
    let file = &first["data"]["savedScreenshots"]["1"];
    assert_eq!(file["fileName"], path.file_name().unwrap().to_str().unwrap());
    assert_eq!(file["captureReliable"], false);
    assert_eq!(file["pngPlaceholder"], true);
    let png = crate::providers::vision::decode_png_bytes(&bytes).unwrap();
    assert_eq!((png.width, png.height), (1, 1));
    assert_eq!(png.rgba, vec![0; 4]);
    assert_eq!(replay["data"]["replayed"], true);
    assert_eq!(replay["evidence"]["stepsRun"], 0);
    assert_eq!(&replay["data"]["savedScreenshots"]["1"], file);
}

#[test]
fn live_workflow_visual_wake_blocks_repetition_after_a_later_failure() {
    let _host = PrintFixtureDpi::enter(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let (_class, window, _, _, _) = print_fixture(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let query = json!({
        "windowHandleHash": crate::providers::window::hash_handle_from_hwnd(window.0),
        "templateBase64": print_fixture_marker_base64(), "minScore": 1.0,
        "minimizedStrategy": "background_wake",
    });
    for (tool, arguments) in [
        ("observe.waitFor", json!({"condition":"image_present", "query":query})),
        ("target.resolve", json!({"kind":"image", "query":query})),
    ] {
        let _ = unsafe { ShowWindow(window.0, SW_SHOWMINNOACTIVE) };
        assert!(unsafe { IsIconic(window.0) }.as_bool());
        let dir = std::env::temp_dir().join(format!("wcm-workflow-wake-{}", crate::trace_id()));
        fs::create_dir(&dir).unwrap();
        let mut env = crate::types::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into());
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.display().to_string());
        let runtime = crate::runtime::Runtime::new(env);
        let args = json!({
            "idempotencyKey":"visual-wake",
            "steps":[
                {"tool":tool,"arguments":arguments},
                {"tool":"target.preview","arguments":{"targetId":"missing-fixture-target"}}
            ]
        });
        let first = runtime.run_tool("workflow.run", &args);
        let woke = !unsafe { IsIconic(window.0) }.as_bool();
        let _ = unsafe { ShowWindow(window.0, SW_SHOWMINNOACTIVE) };
        let minimized_before_retry = unsafe { IsIconic(window.0) }.as_bool();
        let retry = runtime.run_tool("workflow.run", &args);
        let stayed_minimized = unsafe { IsIconic(window.0) }.as_bool();
        fs::remove_file(crate::audit::audit_log_path(runtime.env())).unwrap();
        fs::remove_dir(&dir).unwrap();

        assert!(woke, "{tool}: {first:?}");
        assert_eq!(first["evidence"]["failedStep"], "target.preview", "{tool}: {first:?}");
        assert_eq!(first["evidence"]["stepReceipts"]["0"]["result"]["evidence"]["minimizedWakeApplied"], true);
        assert_eq!(first["evidence"]["idempotencyKeyConsumed"], true, "{tool}");
        assert_eq!(first["error"]["recoverable"], false);
        assert!(minimized_before_retry, "{tool}: fixture was not minimized before retry");
        assert_eq!(retry["evidence"]["degradedReason"], "prior_workflow_side_effect");
        assert_eq!(retry["evidence"]["stepsRun"], 0);
        assert!(stayed_minimized, "{tool} must not wake the window on retry");
    }
}

#[test]
fn live_minimized_image_query_requires_explicit_wake_and_retains_capture_evidence() {
    let _host = PrintFixtureDpi::enter(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let (_class, window, _, _, _) = print_fixture(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let hash = crate::providers::window::hash_handle_from_hwnd(window.0);
    let runtime = crate::runtime::Runtime::new(crate::types::RuntimeEnv::new());
    let mut args = json!({
        "kind": "image",
        "evidenceLevel": "debug",
        "query": {
            "windowHandleHash": hash,
            "templateBase64": print_fixture_marker_base64(),
            "minScore": 1.0,
        },
    });

    unsafe {
        let _ = ShowWindow(window.0, SW_SHOWMINNOACTIVE);
    }
    assert!(unsafe { IsIconic(window.0) }.as_bool());
    let print_calls = PRINT_WINDOW_CALLS.load(Ordering::SeqCst);
    let before = SessionSnapshot::capture();
    let report_only = runtime.run_tool("target.resolve", &args);
    let external = SessionSnapshot::capture().observation_since(before);
    let report_only_minimized = unsafe { IsIconic(window.0) }.as_bool();
    println!(
        "minimized_image_query_report_only={}",
        json!({
            "result": &report_only,
            "independentMinimizedAfter": report_only_minimized,
            "independentForegroundPreserved": external.foreground_preserved,
            "independentCursorPreserved": external.cursor_preserved,
            "fixtureWmPrintCallsBefore": print_calls,
            "fixtureWmPrintCallsAfter": PRINT_WINDOW_CALLS.load(Ordering::SeqCst),
            "strictSessionAcceptancePerformed": false,
            "realApplicationAcceptancePerformed": false,
            "frameFreshnessVerified": false,
        })
    );
    assert_eq!(report_only["ok"], json!(false));
    assert_eq!(report_only["error"]["code"], json!("provider_unavailable"));
    let report_only_evidence = report_only["evidence"].as_object().unwrap();
    assert_eq!(report_only_evidence["degradedReason"], json!("minimized_no_frame"));
    assert_eq!(report_only_evidence["route"], json!("none"));
    assert_eq!(report_only_evidence["captureRoute"], json!("none"));
    assert_eq!(report_only_evidence["minimizedStrategy"], json!("report_only"));
    assert_eq!(report_only_evidence["captureAttempted"], json!(false));
    assert_eq!(report_only_evidence["captureProduced"], json!(false));
    assert_eq!(report_only_evidence["captureFrameReadbackCompleted"], json!(false));
    assert_eq!(report_only_evidence["captureOutputDelivered"], json!(false));
    assert_eq!(report_only_evidence["printWindowFallbackAttempted"], json!(false));
    assert_eq!(report_only_evidence["minimizedWakeAttempted"], json!(false));
    assert_eq!(report_only_evidence["minimizedWakeApplied"], json!(false));
    assert_eq!(report_only_evidence["windowMinimizedBefore"], json!(true));
    assert_eq!(report_only_evidence["windowMinimizedAfter"], json!(true));
    assert_eq!(report_only_evidence["windowStateChanged"], json!(false));
    assert_eq!(report_only_evidence["observationCompleted"], json!(false));
    assert!(!report_only_evidence.contains_key("wgcCleanup"));
    assert!(!report_only_evidence.contains_key("target"));
    assert!(!report_only.contains_key("data"));
    assert_eq!(PRINT_WINDOW_CALLS.load(Ordering::SeqCst), print_calls);
    assert!(report_only_minimized);

    let placeholder = PrintFixturePng::new(format!(
        "wcm-minimized-placeholder-{}.png", crate::result::trace_id(),
    ));
    let before = SessionSnapshot::capture();
    let metadata = screenshot_capture_with_options(&hash, &placeholder.0, CaptureOptions::default()).unwrap();
    let external = SessionSnapshot::capture().observation_since(before);
    let placeholder_png = crate::providers::vision::decode_png_bytes(&fs::read(&placeholder.0).unwrap()).unwrap();
    println!(
        "minimized_screenshot_placeholder={}",
        json!({
            "result": &metadata,
            "pngDimensions": { "width": placeholder_png.width, "height": placeholder_png.height },
            "independentMinimizedAfter": unsafe { IsIconic(window.0) }.as_bool(),
            "independentForegroundPreserved": external.foreground_preserved,
            "independentCursorPreserved": external.cursor_preserved,
            "strictSessionAcceptancePerformed": false,
            "realApplicationAcceptancePerformed": false,
            "frameFreshnessVerified": false,
        }),
    );
    assert_eq!(metadata["captureOutputCompleted"], json!(true));
    assert_eq!(metadata["route"], json!("none"));
    assert_eq!(metadata["captureRoute"], json!("none"));
    assert_eq!(metadata["captureMethod"], json!("minimized-window-metadata-only"));
    assert_eq!(metadata["captureReliable"], json!(false));
    for key in [
        "captureAttempted", "captureProduced", "captureFrameReadbackCompleted",
        "captureOutputDelivered", "printWindowFallbackAttempted",
    ] {
        assert_eq!(metadata[key], json!(false), "{key}");
    }
    assert!(!metadata.contains_key("captureFrameDimensions"));
    assert!(!metadata.contains_key("captureFrameByteCount"));
    assert!(!metadata.contains_key("captureFrameByteBudget"));
    assert!(!metadata.contains_key("wgcCleanup"));
    assert_eq!(metadata["windowMinimizedBefore"], json!(true));
    assert_eq!(metadata["windowMinimizedAfter"], json!(true));
    assert_eq!(metadata["windowStateChanged"], json!(false));
    assert_eq!((placeholder_png.width, placeholder_png.height), (1, 1));
    assert_eq!(metadata["pngPlaceholder"], json!(true));
    assert_eq!(metadata["pngDimensions"], json!({ "width":1, "height":1 }));
    assert_eq!(placeholder_png.rgba, vec![0; 4]);
    assert_eq!(PRINT_WINDOW_CALLS.load(Ordering::SeqCst), print_calls);
    assert!(unsafe { IsIconic(window.0) }.as_bool());

    args["query"]["minimizedStrategy"] = json!("background_wake");
    let before = SessionSnapshot::capture();
    let background_wake = runtime.run_tool("target.resolve", &args);
    let external = SessionSnapshot::capture().observation_since(before);
    let minimized_after = unsafe { IsIconic(window.0) }.as_bool();
    let mut info = WINDOWINFO {
        cbSize: std::mem::size_of::<WINDOWINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetWindowInfo(window.0, &mut info) }.unwrap();
    let expected_bounds = json!({
        "left": info.rcClient.left + 32,
        "top": info.rcClient.top + 64,
        "width": 12,
        "height": 12,
    });
    println!(
        "minimized_image_query_background_wake={}",
        json!({
            "result": &background_wake,
            "expectedPhysicalBounds": &expected_bounds,
            "independentMinimizedAfter": minimized_after,
            "independentForegroundPreserved": external.foreground_preserved,
            "independentCursorPreserved": external.cursor_preserved,
            "fixtureWmPrintCallsAfter": PRINT_WINDOW_CALLS.load(Ordering::SeqCst),
            "strictSessionAcceptancePerformed": false,
            "realApplicationAcceptancePerformed": false,
            "frameFreshnessVerified": false,
        })
    );
    assert_eq!(background_wake["ok"], json!(true));
    assert!(!minimized_after);
    let data = background_wake["data"].as_object().unwrap();
    let evidence = background_wake["evidence"].as_object().unwrap();
    let target = data["target"].as_object().unwrap();
    assert_eq!(data["kind"], json!("image"));
    assert_eq!(target["kind"], json!("image"));
    assert_eq!(evidence["route"], json!("image-template"));
    assert_eq!(target["route"], json!("image-template"));
    assert_eq!(data["score"], json!(1.0));
    assert_eq!(target["score"], data["score"]);
    assert_eq!(target["bounds"], expected_bounds);
    assert_eq!(target["localBounds"]["width"], json!(12));
    assert_eq!(target["localBounds"]["height"], json!(12));
    assert_eq!(data["captureRoute"], json!("wgc-d3d11"));
    assert_eq!(data["captureReliable"], json!(true));
    for key in [
        "captureAttempted", "captureProduced", "captureFrameReadbackCompleted",
        "captureOutputDelivered",
    ] {
        assert_eq!(data[key], json!(true), "{key}");
    }
    assert_eq!(data["printWindowFallbackAttempted"], json!(false));
    let frame_width = data["captureFrameDimensions"]["width"].as_u64().unwrap();
    let frame_height = data["captureFrameDimensions"]["height"].as_u64().unwrap();
    assert!(frame_width > 12 && frame_height > 12, "dimensions must describe the full target frame");
    assert_eq!(data["captureFrameByteCount"], json!(frame_width * frame_height * 4));
    assert_eq!(data["captureFrameByteBudget"], json!(FrameByteBudget::default().max_bytes()));
    assert_eq!(data["minimizedStrategy"], json!("background_wake"));
    assert_eq!(data["minimizedWakeAttempted"], json!(true));
    assert_eq!(data["minimizedWakeApplied"], json!(true));
    assert_eq!(data["wokeFromMinimized"], json!(true));
    assert_eq!(data["windowMinimizedBefore"], json!(true));
    assert_eq!(data["windowMinimizedAfter"], json!(false));
    assert_eq!(data["windowStateChanged"], json!(true));
    assert_eq!(data["zOrderLowered"], json!(true));
    assert_eq!(data["wakeForegroundPreserved"], json!(true));
    assert!(matches!(
        data["wakeZOrderBoundary"].as_str(),
        Some("absolute_bottom" | "immediate_shell_predecessor")
    ));
    assert_eq!(data["observationCompleted"], json!(true));
    assert_eq!(data["observationStatus"], json!("found"));
    assert_eq!(evidence["observationCompleted"], data["observationCompleted"]);
    assert_eq!(evidence["observationStatus"], data["observationStatus"]);

    for key in [
        "captureRoute", "captureReliable", "intrusiveFallbackRequired",
        "wgcError", "wgcRuntimeLifetime", "wgcCleanup",
        "minimizedStrategy", "minimizedWakeAttempted", "minimizedWakeApplied", "wokeFromMinimized",
        "windowMinimizedBefore", "windowMinimizedAfter", "windowStateChanged",
        "zOrderLowered", "wakeZOrderAtBottom", "wakeZOrderAboveShell",
        "wakeZOrderBoundary", "wakeZOrderObservationScope", "wakeForegroundPreserved",
        "foregroundPreserved", "cursorPreserved", "backgroundSafe",
        "captureAttempted", "captureProduced", "printWindowFallbackAttempted",
        "captureFrameDimensions", "captureFrameByteCount", "captureFrameByteBudget",
        "captureFrameReadbackCompleted", "captureOutputDelivered",
    ] {
        let value = data.get(key).unwrap_or_else(|| panic!("data is missing {key}"));
        assert_eq!(evidence.get(key), Some(value), "evidence.{key}");
        assert_eq!(target.get(key), Some(value), "target.{key}");
    }
    for key in [
        "degradedReason", "sessionObservationReason", "wakeError", "wgcCleanupFailed",
    ] {
        assert_eq!(evidence.get(key), data.get(key), "evidence.{key}");
        assert_eq!(target.get(key), data.get(key), "target.{key}");
    }
    for payload in [report_only_evidence, &metadata, data, evidence, target] {
        for key in ["foregroundPreserved", "cursorPreserved"] {
            let value = payload.get(key).unwrap();
            assert!(value.is_boolean() || value.is_null(), "{key}");
        }
        if payload["foregroundPreserved"] != json!(true)
            || payload["cursorPreserved"] != json!(true)
        {
            assert_eq!(payload["backgroundSafe"], json!(false));
        }
        assert_ne!(payload.get("verified"), Some(&json!(true)));
    }
    let cleanup = &data["wgcCleanup"];
    assert_eq!(cleanup["attempted"], json!(true));
    assert_eq!(cleanup["apiAcknowledged"], json!(true));
    assert_eq!(cleanup["observationComplete"], json!(true));
    assert!(cleanup["primitiveAttempts"].as_u64().unwrap() > 0);
    assert_eq!(cleanup["primitiveAcknowledgements"], cleanup["primitiveAttempts"]);
    assert_eq!(cleanup["errors"], json!([]));
    assert_eq!(cleanup["resourceReleaseVerified"], json!(false));
    assert_eq!(
        cleanup["verificationScope"],
        json!("native_cleanup_api_acknowledgements")
    );
}

#[test]
fn wgc_cleanup_failure_withholds_memory_and_png_after_completed_readback() {
    let bounds = normalize_capture_bounds(20, 30, 22, 32);
    let output = PrintFixturePng::new(format!(
        "wcm-wgc-cleanup-{}.png", crate::result::trace_id(),
    ));
    assert!(!output.0.exists());
    let memory_error = capture_window_rgba_from_wgc_result(
        synthetic_target(), bounds, Ok(controlled_wgc_frame()), controlled_wgc_cleanup(true), FrameByteBudget::default(),
    ).unwrap_err();
    let file_error = capture_window_background_from_wgc_result(
        synthetic_target(), bounds, &stable_output(&output.0), Ok(controlled_wgc_frame()), controlled_wgc_cleanup(true),
        FrameByteBudget::default(),
    ).err().unwrap();
    assert!(!output.0.exists());
    for error in [memory_error, file_error] {
        assert_eq!(error.code, "provider_unavailable");
        assert_eq!(error.payload["route"], json!("wgc-d3d11"));
        assert_eq!(error.payload["captureProduced"], json!(true));
        assert_eq!(error.payload["captureFrameReadbackCompleted"], json!(true));
        assert_eq!(error.payload["captureOutputDelivered"], json!(false));
        assert_eq!(error.payload["captureFrameByteBudget"], json!(FrameByteBudget::default().max_bytes()));
        assert_eq!(error.payload["captureReliable"], json!(false));
        assert_eq!(error.payload["printWindowFallbackAttempted"], json!(false));
        assert_eq!(error.payload["observationCompleted"], json!(false));
        assert_eq!(error.payload["wgcCleanup"]["primitiveAttempts"], json!(5));
        assert_eq!(error.payload["wgcCleanup"]["primitiveAcknowledgements"], json!(4));
        assert_eq!(error.payload["wgcCleanup"]["apiAcknowledged"], json!(false));
        assert_eq!(error.payload["wgcCleanup"]["resourceReleaseVerified"], json!(false));
        assert_eq!(
            error.payload["wgcCleanup"]["errors"][0]["resource"],
            json!("Direct3D11CaptureFramePool.RemoveFrameArrived"),
        );
        assert_eq!(error.payload["wgcCleanup"]["errors"][0]["hresult"], json!("0x80004005"));
    }
}

#[test]
fn wgc_cleanup_failure_preserves_original_native_budget_and_session_errors() {
    let bounds = normalize_capture_bounds(0, 0, 2, 2);
    let native = capture_window_rgba_from_wgc_result(
        synthetic_target(), bounds, Err("original controlled capture failure".to_string().into()),
        controlled_wgc_cleanup(true), FrameByteBudget::default(),
    ).unwrap_err();
    assert_eq!(native.message, "original controlled capture failure");
    assert_eq!(native.payload["wgcError"], json!("original controlled capture failure"));
    let budget = FrameByteBudget::new(16);
    let exceeded = budget.validate(3, 2, "wgc_frame_content_size").unwrap_err();
    let mut budget_error = capture_window_rgba_from_wgc_result(
        synthetic_target(), bounds, Err(wgc::CaptureError::BudgetExceeded(exceeded)),
        controlled_wgc_cleanup(true), budget,
    ).unwrap_err();
    attach_memory_capture_failure(
        &mut budget_error, Some(true), Some(false),
        SessionObservation { foreground_preserved: None, cursor_preserved: Some(false) },
        CaptureOptions::default(), None,
    );
    assert_eq!(budget_error.code, "budget_exceeded");
    assert_eq!(budget_error.payload["captureStage"], json!("wgc_frame_content_size"));
    assert_eq!(budget_error.payload["degradedReason"], json!("capture_frame_budget_exceeded"));
    assert_eq!(budget_error.payload["captureFrameByteCount"], json!(24));
    assert_eq!(budget_error.payload["captureFrameByteBudget"], json!(16));
    assert_eq!(budget_error.payload["wgcCleanupFailed"], json!(true));
    assert_eq!(budget_error.payload["captureFrameReadbackCompleted"], json!(false));
    assert_eq!(budget_error.payload["captureOutputDelivered"], json!(false));
    assert_eq!(budget_error.payload["printWindowFallbackAttempted"], json!(false));
    assert_eq!(budget_error.payload["windowStateChanged"], json!(true));
    assert_eq!(budget_error.payload["foregroundPreserved"], json!(null));
    assert_eq!(budget_error.payload["cursorPreserved"], json!(false));
    assert_eq!(budget_error.payload["backgroundSafe"], json!(false));
}

#[test]
fn memory_cursor_setting_survives_visual_evidence_and_capture_errors() {
    for (setting, expected) in [
        (None, json!(null)), (Some(Ok(())), json!(true)),
        (Some(Err("controlled rejection".to_string())), json!(false)),
    ] {
        let options = CaptureOptions { capture_cursor: true, ..CaptureOptions::default() };
        let session = SessionObservation { foreground_preserved: Some(true), cursor_preserved: Some(false) };
        let captured = capture_window_rgba_from_wgc_result(
            synthetic_target(), normalize_capture_bounds(0, 0, 2, 2), Ok(controlled_wgc_frame()),
            controlled_wgc_cleanup(false), FrameByteBudget::default(),
        );
        let timing = json!({"withinCaptureInterval":false, "reason":"before_start_capture"});
        let observation = wgc::CaptureObservation { cursor_setting: setting, frame_timing: Some(timing.clone()), ..Default::default() };
        let frame = finish_memory_capture(
            with_memory_wgc_observation(captured, observation.clone()), options,
            Some(false), Some(false), session, None,
        ).unwrap();
        let mut visual = JsonObject::new();
        frame.attach_capture_evidence(&mut visual);
        let mut failure = ProviderError::unavailable("controlled fallback error");
        failure.payload.insert("route".to_string(), json!("print-window"));
        let failure = finish_memory_capture(
            with_memory_wgc_observation(Err(failure), observation), options,
            Some(false), Some(false), session, None,
        ).unwrap_err();
        assert_eq!(visual["captureRoute"], json!("wgc-d3d11"));
        assert_eq!(failure.payload["captureRoute"], json!("print-window"));
        assert_eq!(failure.message, "controlled fallback error");
        for source in [&visual, &failure.payload] {
            let mut evidence = JsonObject::new();
            super::super::copy_capture_evidence(source, &mut evidence);
            assert_eq!(evidence["captureCursorRequested"], json!(true));
            assert_eq!(evidence["wgcCursorSettingAcknowledged"], expected);
            assert_eq!(evidence["wgcFrameTiming"], timing);
            assert_eq!(evidence["cursorPreserved"], json!(false));
            assert_eq!(evidence["backgroundSafe"], json!(false));
            assert_eq!(evidence.get("wgcCursorSettingError").and_then(serde_json::Value::as_str),
                (expected == json!(false)).then_some("controlled rejection"));
        }
    }
}

#[test]
fn file_cursor_setting_keeps_acknowledgement_separate_from_capture_and_session_failures() {
    for (setting, expected) in [
        (None, json!(null)), (Some(Ok(())), json!(true)),
        (Some(Err("controlled setter rejection".to_string())), json!(false)),
    ] {
        let mut error = ProviderError::unavailable("controlled fallback failure");
        error.payload.insert("route".to_string(), json!("print-window"));
        let observation = wgc::CaptureObservation { cursor_setting: setting, ..Default::default() };
        let result = with_wgc_observation(Err(error), observation).map(|outcome| outcome.capture_progress);
        let error = finish_file_capture(
            result, CaptureOptions { capture_cursor: true, ..CaptureOptions::default() },
            Some(false), Some(false),
            SessionObservation { foreground_preserved: Some(true), cursor_preserved: None }, None,
        ).unwrap_err();
        assert_eq!(error.message, "controlled fallback failure");
        assert_eq!(error.payload["route"], json!("print-window"));
        assert_eq!(error.payload["captureCursorRequested"], json!(true));
        assert_eq!(error.payload["wgcCursorSettingAcknowledged"], expected);
        assert!(!error.payload.contains_key("wgcFrameTiming"));
        assert_eq!(error.payload["cursorPreserved"], json!(null));
        assert_eq!(error.payload["foregroundPreserved"], json!(true));
        assert_eq!(error.payload["minimizedWakeAttempted"], json!(false));
        if expected == json!(false) {
            assert_eq!(error.payload["wgcCursorSettingError"], json!("controlled setter rejection"));
        } else {
            assert!(!error.payload.contains_key("wgcCursorSettingError"));
        }
    }
}

#[test]
fn sparse_wgc_content_survives_memory_and_png_without_fallback() {
    let bounds = normalize_capture_bounds(0, 0, 256, 128);
    let mut source = wgc::CapturedFrame {
        width: 256, height: 128, rgba: [0, 0, 0, 255].repeat(256 * 128),
        ..controlled_wgc_frame()
    };
    for row in source.rgba.as_chunks_mut::<{ 256 * 4 }>().0 {
        row[4] = 200;
    }
    let budget = FrameByteBudget::default();
    let frame = capture_window_rgba_from_wgc_result(
        synthetic_target(), bounds, Ok(source.clone()), controlled_wgc_cleanup(false), budget,
    ).unwrap();
    assert_eq!(frame.route, "wgc-d3d11");
    assert_eq!(frame.capture_evidence()["printWindowFallbackAttempted"], json!(false));
    assert_eq!(frame.rgba, source.rgba);

    let output = PrintFixturePng::new(format!(
        "wcm-sparse-wgc-{}.png", crate::result::trace_id(),
    ));
    let result = capture_window_background_from_wgc_result(
        synthetic_target(), bounds, &stable_output(&output.0), Ok(source), controlled_wgc_cleanup(false), budget,
    );
    let timing = json!({"withinCaptureInterval":true, "applicationRedrawVerified":false});
    let outcome = with_wgc_observation(result, wgc::CaptureObservation {
        cursor_setting: Some(Ok(())), frame_timing: Some(timing.clone()), ..Default::default()
    }).unwrap();
    assert_eq!(outcome.capture_progress["wgcFrameTiming"], timing);
    assert_eq!(outcome.route, "wgc-d3d11");
    assert_eq!(outcome.capture_progress["wgcCursorSettingAcknowledged"], json!(true));
    assert_eq!(outcome.capture_progress["printWindowFallbackAttempted"], json!(false));
    let png = fs::read(&output.0).unwrap();
    assert_eq!(outcome.png_sha256, format!("{:x}", Sha256::digest(&png)));
    let image = crate::providers::vision::decode_png_bytes(&png).unwrap();
    assert_eq!(image.rgba, frame.rgba);
}

#[test]
fn acknowledged_wgc_cleanup_is_retained_without_claiming_verified_resource_release() {
    let bounds = normalize_capture_bounds(20, 30, 22, 32);
    let frame = capture_window_rgba_from_wgc_result(
        synthetic_target(), bounds, Ok(controlled_wgc_frame()), controlled_wgc_cleanup(false), FrameByteBudget::default(),
    ).unwrap();
    let evidence = frame.capture_evidence();
    for key in [
        "captureAttempted", "captureProduced", "captureFrameReadbackCompleted", "captureOutputDelivered",
    ] {
        assert_eq!(evidence[key], json!(true), "{key}");
    }
    assert_eq!(evidence["printWindowFallbackAttempted"], json!(false));
    assert_eq!(evidence["captureFrameDimensions"], json!({ "width": 2, "height": 2 }));
    assert_eq!(evidence["captureFrameByteCount"], json!(16));
    assert_eq!(evidence["allBlackFrame"], json!(false));
    assert_eq!(evidence["captureFrameByteBudget"], json!(FrameByteBudget::default().max_bytes()));
    assert_eq!(evidence["wgcCleanup"]["primitiveAttempts"], json!(5));
    assert_eq!(evidence["wgcCleanup"]["apiAcknowledged"], json!(true));
    assert_eq!(evidence["wgcCleanup"]["resourceReleaseVerified"], json!(false));
    assert_eq!(evidence["foregroundPreserved"], json!(null));
    assert_eq!(evidence["backgroundSafe"], json!(false));
    let output = PrintFixturePng::new(format!(
        "wcm-wgc-cleanup-ack-{}.png", crate::result::trace_id(),
    ));
    let outcome = capture_window_background_from_wgc_result(
        synthetic_target(), bounds, &stable_output(&output.0), Ok(controlled_wgc_frame()), controlled_wgc_cleanup(false),
        FrameByteBudget::default(),
    ).unwrap();
    let image = crate::providers::vision::decode_png_bytes(&fs::read(&output.0).unwrap()).unwrap();
    assert_eq!((image.width, image.height), (2, 2));
    assert_eq!(image.rgba, vec![255; 16]);
    let mut expected = completed_frame_evidence(2, 2, 16, false, true, Some(FrameByteBudget::default()));
    expected.insert("allBlackFrame".to_string(), json!(false));
    expected.insert("wgcBorderDisabled".into(), json!(true));
    expected.insert("wgcCursorDisabled".into(), json!(true));
    expected.insert("d3dDriver".into(), json!("controlled"));
    expected.insert("wgcRuntimeLifetime".into(), json!("controlled"));
    expected.insert("wgcCleanup".into(), json!(controlled_wgc_cleanup(false).payload()));
    assert_eq!(outcome.capture_progress, expected);
    assert_eq!(outcome.capture_progress["wgcCleanup"]["apiAcknowledged"], json!(true));
}

fn controlled_region_capture(
    output: &CaptureOutput<'_>, fallback: bool,
) -> Result<CaptureOutcome, ProviderError> {
    let bounds = normalize_capture_bounds(-2, 30, 2, 33);
    let budget = FrameByteBudget::default();
    let rgba = (0u8..12).flat_map(|n| [n, 0, 0, 255]).collect();
    if fallback {
        write_print_window_frame(
            output, PrintWindowFrame {
                bounds, source_dimensions: (8, 6), rgba, all_black: false, worker: None,
            }, false, Some("WGC unavailable".into()), controlled_wgc_cleanup(false).payload(), budget,
        )
    } else {
        let frame = wgc::CapturedFrame { width: 4, height: 3, rgba, ..controlled_wgc_frame() };
        // The frame, not the earlier window bounds, determines which pixels exist.
        let stale_bounds = normalize_capture_bounds(-2, 30, 6, 36);
        capture_window_background_from_wgc_result(
            synthetic_target(), stale_bounds, output, Ok(frame), controlled_wgc_cleanup(false), budget,
        )
    }
}

#[test]
fn memory_png_reuses_wgc_and_print_window_region_output() {
    let region = CaptureRegion { left: 1, top: 1, width: 3, height: 2 };
    for fallback in [false, true] {
        let output = memory_output(1024, Some(region), &|| Some(true));
        let outcome = controlled_region_capture(&output, fallback).unwrap();
        assert_eq!(outcome.route, if fallback { "print-window" } else { "wgc-d3d11" });
        let mut receipt = output.metadata(outcome.capture_progress).unwrap();
        receipt.insert("pngSha256".into(), json!(outcome.png_sha256));
        let (result, _) = check_file_sample(Ok(receipt), Some(false), &output);
        let (result, bytes) = take_output_bytes(result, &output);
        let receipt = result.unwrap();
        let image = crate::providers::vision::decode_png_bytes(&bytes.unwrap()).unwrap();
        assert_eq!((image.width, image.height), (3, 2));
        let expected: Vec<u8> = [5, 6, 7, 9, 10, 11].into_iter().flat_map(|n| [n, 0, 0, 255]).collect();
        assert_eq!(image.rgba, expected);
        assert_eq!(receipt["captureFrameDimensions"], json!({"width": 4, "height": 3}));
        assert_eq!(receipt["printWindowFallbackAttempted"], fallback);
        assert_eq!(receipt["fileSaved"], false);
        assert!(!receipt.contains_key("path"));
        assert!(output.staged_path().is_none());
    }
}

#[test]
fn screenshot_region_outputs_only_selected_rows_and_preserves_frame_evidence() {
    let file = PrintFixturePng::new(format!("wcm-region-{}.png", crate::result::trace_id()));
    let mut output = stable_output(&file.0);
    let region = CaptureRegion { left: 1, top: 1, width: 3, height: 2 };
    output.region = Some(region);
    for fallback in [false, true] {
        let outcome = controlled_region_capture(&output, fallback).unwrap();
        let bytes = fs::read(&file.0).unwrap();
        let image = crate::providers::vision::decode_png_bytes(&bytes).unwrap();
        assert_eq!((image.width, image.height), (3, 2));
        let expected: Vec<u8> = [5, 6, 7, 9, 10, 11].into_iter().flat_map(|n| [n, 0, 0, 255]).collect();
        assert_eq!(image.rgba, expected);
        assert_eq!((outcome.left, outcome.top, outcome.width, outcome.height), (-1, 31, 3, 2));
        assert!(outcome.reliable);
        let mut progress = outcome.capture_progress;
        record_png_output(&mut progress, outcome.width, outcome.height);
        assert_eq!(progress["pngDimensions"], json!({"width":3,"height":2}));
        assert_eq!(progress["captureRegion"], json!(region));
        assert_eq!(progress["captureFrameDimensions"], json!({"width":4,"height":3}));
        assert_eq!(progress["captureFrameByteCount"], 48);
        assert_eq!(progress["captureFrameByteBudget"], FrameByteBudget::default().max_bytes());
        assert_eq!(progress["captureOutputDelivered"], true);
        assert_eq!(progress["printWindowFallbackAttempted"], fallback);
        if fallback {
            assert_eq!(progress["printWindowSourceDimensions"], json!({"width":8,"height":6}));
        }
    }
}

#[test]
fn screenshot_region_black_pixel_is_real_but_unreliable_without_changing_routes() {
    let file = PrintFixturePng::new(format!("wcm-black-region-{}.png", crate::result::trace_id()));
    let mut output = stable_output(&file.0);
    output.region = Some(CaptureRegion { left: 0, top: 0, width: 1, height: 1 });
    for fallback in [false, true] {
        let mut outcome = controlled_region_capture(&output, fallback).unwrap();
        assert_eq!(outcome.route, if fallback { "print-window" } else { "wgc-d3d11" });
        assert!(!outcome.reliable);
        assert_eq!(outcome.degraded_reason, Some("capture_region_black"));
        record_png_output(&mut outcome.capture_progress, outcome.width, outcome.height);
        assert_eq!(outcome.capture_progress["allBlackFrame"], true);
        assert_eq!(outcome.capture_progress["pngPlaceholder"], false);
        let image = crate::providers::vision::decode_png_bytes(&fs::read(&file.0).unwrap()).unwrap();
        assert_eq!(image.rgba, [0, 0, 0, 255]);
    }
}

#[test]
fn screenshot_region_validates_stride_and_screen_origin_before_compacting() {
    let region = CaptureRegion { left: 1, top: 1, width: 1, height: 1 };
    let bounds = normalize_capture_bounds(0, 0, 2, 2);
    for (frame, len) in [
        (bounds, 15), (bounds, 17),
        (NormalizedBounds { left: i32::MAX, ..bounds }, 16),
        (NormalizedBounds { top: i32::MAX, ..bounds }, 16),
    ] {
        let mut pixels: Vec<u8> = (0..len).collect();
        let original = pixels.clone();
        assert!(region.crop(frame, &mut pixels).is_err());
        assert_eq!(pixels, original);
    }
}

#[test]
fn screenshot_region_never_replaces_output_for_missing_or_out_of_bounds_pixels() {
    let file = PrintFixturePng::new(format!("wcm-no-region-{}.png", crate::result::trace_id()));
    fs::write(&file.0, b"original").unwrap();
    let mut output = stable_output(&file.0);
    for (left, top) in [(4, 0), (0, 3), (u32::MAX, 0), (0, u32::MAX)] {
        output.region = Some(CaptureRegion { left, top, width: 1, height: 1 });
        for fallback in [false, true] {
            let err = controlled_region_capture(&output, fallback).err().unwrap();
            assert_eq!(err.code, "validation_failed");
            assert_eq!(err.payload["inputPath"], "$.region");
            assert_eq!(err.payload["captureFrameDimensions"], json!({"width":4,"height":3}));
            assert_eq!(err.payload["captureProduced"], true);
            assert_eq!(err.payload["captureOutputCompleted"], false);
            assert_eq!(err.payload["captureOutputDelivered"], false);
            assert_eq!(err.payload["printWindowFallbackAttempted"], fallback);
            assert!(output.staged_path().is_none());
            assert_eq!(fs::read(&file.0).unwrap(), b"original");
        }
    }
    output.region = Some(CaptureRegion { left: 0, top: 0, width: 1, height: 1 });
    for reason in ["empty_window_bounds", "minimized_no_frame"] {
        let mut progress = JsonObject::new();
        mark_capture_not_attempted(&mut progress);
        let err = write_placeholder_png(&output, &mut progress, reason).unwrap_err();
        assert_eq!(err.payload["degradedReason"], "capture_region_no_frame");
        assert_eq!(err.payload["captureProduced"], false);
        assert_eq!(err.payload["captureOutputCompleted"], false);
        assert_eq!(err.payload["captureOutputDelivered"], false);
        assert_eq!(fs::read(&file.0).unwrap(), b"original");
    }
}

#[test]
fn png_metadata_failure_preserves_native_frame_diagnostics_without_delivery() {
    let file = PrintFixturePng::new(format!(
        "wcm-metadata-{}.png", crate::result::trace_id(),
    ));
    let output = stable_output(&file.0);
    let bounds = normalize_capture_bounds(0, 0, 2, 2);
    let budget = FrameByteBudget::default();
    for fallback in [false, true] {
        let outcome = if fallback {
            write_print_window_frame(
                &output, PrintWindowFrame {
                    bounds, source_dimensions: (4, 4), rgba: vec![255; 16], all_black: false, worker: None,
                }, false, Some("WGC unavailable".into()), controlled_wgc_cleanup(false).payload(), budget,
            )
        } else {
            capture_window_background_from_wgc_result(
                synthetic_target(), bounds, &output, Ok(controlled_wgc_frame()), controlled_wgc_cleanup(false), budget,
            )
        }.unwrap();
        let success = read_png_metadata(&file.0, outcome.capture_progress.clone()).unwrap();
        assert_eq!(success["captureOutputDelivered"], true);
        assert_eq!(success["bytes"], fs::metadata(&file.0).unwrap().len());
        let error = read_png_metadata(&file.0.join("missing"), outcome.capture_progress).unwrap_err();
        assert_eq!(error.code, "provider_unavailable");
        let receipt = error.payload;
        assert_eq!(receipt["captureStage"], "output_metadata");
        assert_eq!(receipt["captureOutputCompleted"], true);
        assert_eq!(receipt["captureOutputDelivered"], false);
        assert_eq!(receipt["captureFrameReadbackCompleted"], true);
        assert_eq!(receipt["wgcCleanup"]["apiAcknowledged"], true);
        assert!(!receipt.contains_key("bytes"));
        if fallback {
            assert_eq!(receipt["wgcError"], "WGC unavailable");
            assert_eq!(receipt["printWindowResampled"], true);
            assert_eq!(receipt["printWindowSourceDimensions"], json!({"width":4,"height":4}));
        } else {
            assert_eq!(receipt["wgcRuntimeLifetime"], "controlled");
            assert_eq!(receipt["d3dDriver"], "controlled");
            assert_eq!(receipt["wgcBorderDisabled"], true);
            assert_eq!(receipt["wgcCursorDisabled"], true);
        }
    }
}

#[test]
fn completed_native_frames_retain_readback_when_png_output_write_fails() {
    let (_class, window, outer, _, visible) = print_fixture(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let output = PrintFixturePng::new(format!(
        "wcm-capture-output-blocker-{}.png", crate::result::trace_id(),
    ));
    // Own an exclusive file so its child path cannot become an output directory.
    drop(fs::OpenOptions::new().write(true).create_new(true).open(&output.0).unwrap());
    let blocked_path = output.0.join("shot.png");
    let mut black_frame = controlled_wgc_frame();
    black_frame.rgba.fill(0);
    let outer_dimensions = ((outer.right - outer.left) as u32, (outer.bottom - outer.top) as u32);
    for (wgc_result, route, dimensions, fallback, wgc_error) in [
        (
            Ok(controlled_wgc_frame()), "wgc-d3d11", (2_u32, 2_u32), false, None,
        ),
        (
            Err("controlled WGC unavailable".to_string().into()), "print-window",
            outer_dimensions, true, Some("controlled WGC unavailable"),
        ),
        (
            Ok(black_frame), "print-window", outer_dimensions, true,
            Some("WGC returned an all-black frame."),
        ),
    ] {
        let print_calls = PRINT_WINDOW_CALLS.load(Ordering::SeqCst);
        let before = SessionSnapshot::capture();
        let mut error = capture_window_background_from_wgc_result(
            (window.0, TargetIdentity::capture(window.0).unwrap()), visible, &stable_output(&blocked_path), wgc_result, controlled_wgc_cleanup(false),
            FrameByteBudget::default(),
        ).err().unwrap();
        // WM_PRINT callbacks are diagnostics, not a count of native PrintWindow invocations.
        error.payload.insert("fixtureWmPrintCallsBefore".to_string(), json!(print_calls));
        error.payload.insert(
            "fixtureWmPrintCallsAfter".to_string(),
            json!(PRINT_WINDOW_CALLS.load(Ordering::SeqCst)),
        );
        record_print_session(before, &mut error.payload);
        assert_eq!(error.code, "provider_unavailable");
        assert!(error.message.starts_with("create_dir_all failed:"));
        assert_eq!(error.payload["route"], json!(route));
        assert_eq!(error.payload["captureStage"], json!("output_write"));
        assert_eq!(error.payload["degradedReason"], json!("capture_output_write_failed"));
        for key in ["captureAttempted", "captureProduced", "captureFrameReadbackCompleted"] {
            assert_eq!(error.payload[key], json!(true), "{key}");
        }
        assert_eq!(error.payload["captureOutputDelivered"], json!(false));
        assert_eq!(error.payload["captureFrameByteBudget"], json!(FrameByteBudget::default().max_bytes()));
        assert_eq!(error.payload["printWindowFallbackAttempted"], json!(fallback));
        assert_eq!(
            error.payload["captureFrameDimensions"],
            json!({ "width": dimensions.0, "height": dimensions.1 }),
        );
        assert_eq!(
            error.payload["captureFrameByteCount"],
            json!(dimensions.0 as usize * dimensions.1 as usize * 4),
        );
        assert_eq!(error.payload["wgcCleanup"]["apiAcknowledged"], json!(true));
        assert_eq!(error.payload["wgcCleanup"]["resourceReleaseVerified"], json!(false));
        if !fallback {
            assert_eq!(error.payload["d3dDriver"], "controlled");
            assert_eq!(error.payload["wgcBorderDisabled"], true);
            assert_eq!(error.payload["wgcCursorDisabled"], true);
        }
        if fallback {
            assert_eq!(error.payload["wgcError"], json!(wgc_error));
            assert_eq!(error.payload["printWindowFrameProduced"], json!(true));
            assert_eq!(error.payload["captureBounds"]["width"], json!(dimensions.0));
            assert_eq!(error.payload["captureBounds"]["height"], json!(dimensions.1));
            assert!(error.payload["printWindowSourceDimensions"]["width"].as_u64().unwrap() > 0);
            assert!(error.payload["printWindowSourceDimensions"]["height"].as_u64().unwrap() > 0);
        } else {
            assert!(!error.payload.contains_key("printWindowFrameProduced"));
            assert!(!error.payload.contains_key("printWindowSourceDimensions"));
        }
        assert!(!error.payload.contains_key("path"));
        assert!(!error.payload.contains_key("captureOutputCompleted"));
        assert!(!blocked_path.exists());
        assert_eq!(fs::metadata(&output.0).unwrap().len(), 0);
    }
}

#[test]
fn print_window_budget_checks_both_pixel_planes_before_native_allocation() {
    for (budget, small, large, byte_count) in [
        (
            FrameByteBudget::new(16),
            normalize_capture_bounds(0, 0, 2, 2),
            normalize_capture_bounds(0, 0, 3, 2),
            24_u64,
        ),
        (
            FrameByteBudget::default(),
            normalize_capture_bounds(0, 0, 4096, 4096),
            normalize_capture_bounds(0, 0, 4096, 4097),
            67_125_248,
        ),
    ] {
        for (physical, native, stage) in [
            (large, small, "print_window_physical_size"),
            (small, large, "print_window_native_size"),
        ] {
            let error = capture_print_window_rgba_in_scope(
                HWND::default(), physical, native, budget,
                &mut |_| panic!("An over-budget frame must not report allocation or call native APIs."),
            ).unwrap_err();
            assert_eq!(error.code, "budget_exceeded");
            assert_eq!(error.payload["route"], json!("print-window"));
            assert_eq!(error.payload["captureStage"], json!(stage));
            assert_eq!(error.payload["captureFrameByteCount"], json!(byte_count));
            assert_eq!(error.payload["captureFrameByteBudget"], json!(budget.max_bytes()));
            assert_eq!(error.payload["printWindowFrameProduced"], json!(false));
            assert_eq!(error.payload["overBudgetFrameAllocationAttempted"], json!(false));
        }
    }
}

#[test]
fn print_window_budget_failure_retains_wgc_and_session_evidence_without_rendering() {
    let (_class, window, _, _, visible) =
        print_fixture(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let before = SessionSnapshot::capture();
    let print_calls = PRINT_WINDOW_CALLS.load(Ordering::SeqCst);
    let mut error = capture_window_rgba_from_wgc_result(
        (window.0, TargetIdentity::capture(window.0).unwrap()),
        visible,
        Err("controlled WGC unavailable".to_string().into()),
        NativeCleanupReport::default(),
        FrameByteBudget::new(16),
    ).unwrap_err();
    let observation = SessionSnapshot::capture().observation_since(before);
    attach_memory_capture_failure(
        &mut error, Some(false), Some(false), observation, CaptureOptions::default(), None,
    );
    println!(
        "print-window-frame-budget-acceptance={}",
        json!({
            "code": error.code, "message": error.message, "payload": error.payload,
            "fixtureWmPrintCallsBefore": print_calls,
            "fixtureWmPrintCallsAfter": PRINT_WINDOW_CALLS.load(Ordering::SeqCst),
        }),
    );
    assert_eq!(PRINT_WINDOW_CALLS.load(Ordering::SeqCst), print_calls);
    assert_eq!(error.code, "budget_exceeded");
    assert_eq!(error.payload["captureStage"], json!("print_window_physical_size"));
    assert_eq!(error.payload["captureReliable"], json!(false));
    assert_eq!(error.payload["captureRoute"], json!("print-window"));
    assert_eq!(error.payload["wgcError"], json!("controlled WGC unavailable"));
    assert_eq!(error.payload["windowStateChanged"], json!(false));
    assert_eq!(error.payload["printWindowFrameProduced"], json!(false));
    assert_eq!(error.payload["observationCompleted"], json!(false));
    assert!(error.payload.contains_key("foregroundPreserved"));
    assert!(error.payload.contains_key("cursorPreserved"));
}

#[test]
fn print_window_png_fallback_preserves_outer_extent_and_client_edge_marker() {
    for target_context in [
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        DPI_AWARENESS_CONTEXT_UNAWARE,
    ] {
        let (_class, window, outer, _, visible) = print_fixture(target_context);
        let (marker_center, edge_center) = print_marker_centers(window.0);
        let _host = PrintFixtureDpi::enter(DPI_AWARENESS_CONTEXT_UNAWARE);
        let output = PrintFixturePng::new(format!(
            "wcm-print-window-{}.png",
            crate::result::trace_id(),
        ));
        let before = SessionSnapshot::capture();
        let outcome = capture_window_background_from_wgc_result(
            (window.0, TargetIdentity::capture(window.0).unwrap()),
            visible,
            &stable_output(&output.0),
            Err("controlled WGC unavailable".to_string().into()),
            NativeCleanupReport::default(),
            FrameByteBudget::default(),
        )
        .unwrap();
        assert_eq!(
            outcome.capture_progress["captureFrameByteBudget"],
            json!(FrameByteBudget::default().max_bytes()),
        );
        let image =
            crate::providers::vision::decode_png_bytes(&fs::read(&output.0).unwrap()).unwrap();
        let mut evidence = outcome.capture_progress.clone();
        evidence.insert("route".to_string(), json!(outcome.route));
        evidence.insert(
            "actualDimensions".to_string(),
            json!({ "width": image.width, "height": image.height }),
        );
        evidence.insert(
            "expectedDimensions".to_string(),
            json!({
                "width": outer.right - outer.left, "height": outer.bottom - outer.top,
            }),
        );
        record_print_session(before, &mut evidence);
        assert_print_worker_completed(&evidence);
        assert_eq!(outcome.route, "print-window");
        for key in [
            "captureAttempted", "captureProduced", "captureFrameReadbackCompleted",
            "captureOutputDelivered", "printWindowFallbackAttempted",
        ] {
            assert_eq!(evidence[key], json!(true), "{key}");
        }
        assert_eq!(
            evidence["captureFrameDimensions"],
            json!({ "width": image.width, "height": image.height }),
        );
        assert_eq!(evidence["captureFrameByteCount"], json!(image.rgba.len()));
        assert_eq!(image.rgba.len(), image.width as usize * image.height as usize * 4);
        assert_eq!(evidence["wgcError"], "controlled WGC unavailable");
        assert_eq!(
            (image.width, image.height),
            (
                (outer.right - outer.left) as u32,
                (outer.bottom - outer.top) as u32,
            )
        );
        assert_eq!((outcome.width, outcome.height), (image.width, image.height));
        assert_eq!((outcome.left, outcome.top), (outer.left, outer.top));
        assert_eq!(
            print_pixel_at_screen(
                &image.rgba,
                image.width,
                (outcome.left, outcome.top),
                marker_center,
            ),
            &[240, 32, 16, 255]
        );
        assert_eq!(
            print_pixel_at_screen(
                &image.rgba,
                image.width,
                (outcome.left, outcome.top),
                edge_center,
            ),
            &[16, 240, 32, 255]
        );
        assert_print_fixture_host(DPI_AWARENESS_CONTEXT_UNAWARE);
    }
}

#[test]
fn print_window_resampling_preserves_rgba_and_complete_source_extent() {
    let bgra = [3, 2, 1, 0, 6, 5, 4, 255, 9, 8, 7, 120, 12, 11, 10, 80];
    assert_eq!(
        bgra_to_physical_rgba(&bgra, (2, 2), (2, 2)),
        bgra_to_rgba(&bgra, 4)
    );
    let scaled = bgra_to_physical_rgba(&bgra, (2, 2), (4, 6));
    assert_eq!(scaled.len(), 4 * 6 * 4);
    for (point, expected) in [
        ((0, 0), [1, 2, 3, 255]),
        ((2, 0), [4, 5, 6, 255]),
        ((0, 3), [7, 8, 9, 255]),
        ((3, 5), [10, 11, 12, 255]),
    ] {
        assert_eq!(print_pixel_at_screen(&scaled, 4, (0, 0), point), &expected);
    }
    assert_eq!(bgra_to_physical_rgba(&bgra, (2, 2), (1, 1)), [1, 2, 3, 255]);
}

#[test]
fn print_window_bounds_reject_empty_and_oversized_rectangles_without_clipping() {
    let bounds = print_window_bounds(dpi::ScreenRect::new(-1920, -200, -640, 880)).unwrap();
    assert_eq!(
        (bounds.left, bounds.top, bounds.width, bounds.height),
        (-1920, -200, 1280, 1080)
    );
    assert!(bounds.negative_origin);
    let limit = MAX_CAPTURE_DIM as i32;
    assert_eq!(
        print_window_bounds(dpi::ScreenRect::new(0, 0, limit, limit))
            .unwrap()
            .width,
        MAX_CAPTURE_DIM
    );
    for outer in [
        dpi::ScreenRect::new(10, 20, 10, 30),
        dpi::ScreenRect::new(10, 20, 20, 10),
        dpi::ScreenRect::new(0, 0, limit + 1, 10),
        dpi::ScreenRect::new(0, 0, 10, limit + 1),
        dpi::ScreenRect::new(i32::MIN, 0, i32::MAX, 10),
    ] {
        let error = print_window_bounds(outer).unwrap_err();
        assert_eq!(error.code, "provider_unavailable");
        assert_eq!(error.payload["route"], json!("print-window"));
        assert_eq!(error.payload["captureStage"], json!("geometry_validation"));
        assert_eq!(
            error.payload["captureDimensionLimit"],
            json!(MAX_CAPTURE_DIM)
        );
        assert_eq!(
            error.payload["captureBounds"]["width"],
            json!(i64::from(outer.right) - i64::from(outer.left))
        );
        assert_eq!(
            error.payload["captureBounds"]["height"],
            json!(i64::from(outer.bottom) - i64::from(outer.top))
        );
        assert!(
            error.payload["degradedReason"]
                .as_str()
                .is_some_and(|reason| reason.starts_with("print_window_"))
        );
    }
}

#[test]
fn print_window_dpi_scope_failures_preserve_original_errors_and_unsafe_state() {
    let unavailable = finish_print_window_dpi_scope(None).unwrap_err();
    assert_eq!(unavailable.payload["captureFrameReadbackCompleted"], false);
    assert_eq!(
        unavailable.payload["captureStage"],
        json!("dpi_scope_enter")
    );
    assert_eq!(
        unavailable.payload["dpiContextRestored"],
        serde_json::Value::Null
    );
    assert_eq!(
        unavailable.payload["printWindowFrameProduced"],
        json!(false)
    );

    let bounds = normalize_capture_bounds(20, 30, 22, 32);
    let frame = PrintWindowFrame {
        worker: None,
        bounds,
        source_dimensions: (1, 1),
        rgba: [1, 2, 3, 255].repeat(4),
        all_black: false,
    };
    let mut error = finish_print_window_dpi_scope(Some((Ok(Some(frame)), false))).unwrap_err();
    assert_eq!(error.payload["captureStage"], json!("dpi_scope_restore"));
    // The worker serializes this error before the parent adds capture evidence.
    assert_eq!(error.payload["captureFrameReadbackCompleted"], true);
    assert_eq!(error.payload["printWindowFrameProduced"], json!(true));
    assert_eq!(error.payload["dpiContextRestored"], json!(false));
    assert_eq!(error.payload["captureBounds"]["left"], json!(20));
    assert_eq!(error.payload["printWindowResampled"], json!(true));
    assert_eq!(
        error.payload["printWindowSourceDimensions"],
        json!({ "width": 1, "height": 1 })
    );
    let session = SessionSnapshot {
        foreground: Some(1234),
        cursor: Some((40, 50)),
    };
    attach_memory_capture_failure(
        &mut error,
        Some(true),
        Some(false),
        session.observation_since(session),
        CaptureOptions::default(),
        None,
    );
    assert_eq!(error.payload["route"], json!("print-window"));
    assert_eq!(error.payload["captureRoute"], json!("print-window"));
    assert_eq!(error.payload["captureReliable"], json!(false));
    assert_eq!(error.payload["backgroundSafe"], json!(false));
    assert_eq!(error.payload["foregroundPreserved"], json!(true));
    assert_eq!(error.payload["cursorPreserved"], json!(true));
    assert_eq!(error.payload["windowStateChanged"], json!(true));
    assert_eq!(error.payload["observationCompleted"], json!(false));

    let missing = finish_print_window_dpi_scope(Some((Ok(None), false))).unwrap_err();
    assert_eq!(missing.payload["captureFrameReadbackCompleted"], false);
    let mut original = ProviderError::unavailable("original capture fixture failure");
    original
        .payload
        .insert("captureStage".to_string(), json!("fixture_capture"));
    original.payload.insert(
        "degradedReason".to_string(),
        json!("original_capture_failure"),
    );
    let error = finish_print_window_dpi_scope(Some((Err(original), false))).unwrap_err();
    assert_eq!(error.message, "original capture fixture failure");
    assert_eq!(error.payload["captureFrameReadbackCompleted"], false);
    assert_eq!(error.payload["captureStage"], json!("fixture_capture"));
    assert_eq!(
        error.payload["degradedReason"],
        json!("original_capture_failure")
    );
    assert_eq!(error.payload["dpiContextRestored"], json!(false));
    assert_eq!(
        error.payload["printWindowFrameProduced"],
        serde_json::Value::Null
    );
    assert_eq!(
        error.payload["dpiContextError"]["code"],
        json!("print_window_dpi_context_restore_failed")
    );

    for restored in [true, false] {
        let mut rejected = ProviderError::unavailable("frame budget exceeded");
        rejected.payload.insert("printWindowFrameProduced".into(), json!(false));
        let error = finish_print_window_dpi_scope(Some((Err(rejected), restored))).unwrap_err();
        assert_eq!(error.payload["printWindowFrameProduced"], false);
        assert_eq!(error.payload["captureFrameReadbackCompleted"], false);
    }
}
