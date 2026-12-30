use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::thread;
use std::time::Instant;

use windows::Win32::Graphics::Gdi::{
    CreateFontW, DT_CENTER, DT_SINGLELINE, DT_VCENTER, DrawTextW, FONT_CHARSET,
    FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION, FONT_QUALITY, SetBkColor, SetTextColor,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GWLP_USERDATA, GetWindowLongPtrW, IsWindow, MSG, PM_REMOVE, PeekMessageW,
    SetWindowLongPtrW, TranslateMessage,
};

type CaptureCallback = Box<dyn FnMut(&Result<InMemoryFrame, ProviderError>)>;

struct CaptureObserver {
    window_hash: String,
    callback: CaptureCallback,
}

thread_local! {
    static CAPTURE_OBSERVER: RefCell<Option<CaptureObserver>> = const { RefCell::new(None) };
}

/// This guard cannot move to another thread; unwinding clears its thread-local callback.
struct CaptureObserverScope(std::marker::PhantomData<Rc<()>>);

impl CaptureObserverScope {
    fn enter(window_hash: String, callback: CaptureCallback) -> Self {
        CAPTURE_OBSERVER.with(|slot| {
            let mut slot = slot.borrow_mut();
            assert!(slot.is_none(), "capture observer already installed");
            *slot = Some(CaptureObserver {
                window_hash,
                callback,
            });
        });
        Self(std::marker::PhantomData)
    }
}

impl Drop for CaptureObserverScope {
    fn drop(&mut self) {
        CAPTURE_OBSERVER.with(|slot| *slot.borrow_mut() = None);
    }
}

pub(super) fn notify_capture_completed(
    window_hash: &str,
    result: &Result<InMemoryFrame, ProviderError>,
) {
    CAPTURE_OBSERVER.with(|slot| {
        // A callback's recursive capture is not another wait-provider sample.
        let Ok(mut slot) = slot.try_borrow_mut() else {
            return;
        };
        if let Some(observer) = slot
            .as_mut()
            .filter(|observer| observer.window_hash == window_hash)
        {
            (observer.callback)(result);
        }
    });
}

unsafe extern "system" fn transition_fixture_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message != WM_PAINT {
        return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
    }
    let mut paint = PAINTSTRUCT::default();
    let dc = unsafe { BeginPaint(hwnd, &mut paint) };
    let mut client = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut client) }.is_ok() {
        let white = unsafe { CreateSolidBrush(COLORREF(0x00FF_FFFF)) };
        let _ = unsafe { FillRect(dc, &client, white) };
        let _ = unsafe { DeleteObject(white.into()) };
        if unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } == 1 {
            for x in 0..24 {
                let rect = RECT {
                    left: 13 + x,
                    top: 17,
                    right: 14 + x,
                    bottom: 41,
                };
                let brush =
                    unsafe { CreateSolidBrush(COLORREF(if x % 2 == 0 { 0 } else { 0x00FF_FFFF })) };
                let _ = unsafe { FillRect(dc, &rect, brush) };
                let _ = unsafe { DeleteObject(brush.into()) };
            }
            let name: Vec<_> = "Segoe UI\0".encode_utf16().collect();
            let font = unsafe {
                CreateFontW(
                    48,
                    0,
                    0,
                    0,
                    700,
                    0,
                    0,
                    0,
                    FONT_CHARSET(0),
                    FONT_OUTPUT_PRECISION(0),
                    FONT_CLIP_PRECISION(0),
                    FONT_QUALITY(0),
                    0,
                    PCWSTR(name.as_ptr()),
                )
            };
            if !font.is_invalid() {
                let previous = unsafe { SelectObject(dc, HGDIOBJ(font.0)) };
                let _ = unsafe { SetTextColor(dc, COLORREF(0)) };
                let _ = unsafe { SetBkColor(dc, COLORREF(0x00FF_FFFF)) };
                let mut text: Vec<_> = "HELLO".encode_utf16().collect();
                let mut text_rect = RECT {
                    left: 60,
                    top: 70,
                    right: client.right - 20,
                    bottom: 160,
                };
                let _ = unsafe {
                    DrawTextW(
                        dc,
                        &mut text,
                        &mut text_rect,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                    )
                };
                let _ = unsafe { SelectObject(dc, previous) };
                let _ = unsafe { DeleteObject(HGDIOBJ(font.0)) };
            }
        }
    }
    let _ = unsafe { EndPaint(hwnd, &paint) };
    LRESULT(0)
}

#[derive(Clone, Copy)]
enum FixtureMutation {
    Reveal,
    Destroy,
}

struct FixtureCommand {
    mutation: FixtureMutation,
    reply: mpsc::Sender<Result<JsonObject, String>>,
}

struct MutationFailure {
    stage: &'static str,
    message: String,
}

fn request_mutation(
    mutation: FixtureMutation,
    timeout: Duration,
    send: impl FnOnce(FixtureCommand) -> Result<(), mpsc::SendError<FixtureCommand>>,
) -> Result<JsonObject, MutationFailure> {
    let (reply, receive) = mpsc::channel();
    send(FixtureCommand { mutation, reply }).map_err(|error| MutationFailure {
        stage: "send_disconnected",
        message: error.to_string(),
    })?;
    receive
        .recv_timeout(timeout)
        .map_err(|error| MutationFailure {
            stage: match error {
                mpsc::RecvTimeoutError::Timeout => "reply_timeout",
                mpsc::RecvTimeoutError::Disconnected => "reply_disconnected",
            },
            message: error.to_string(),
        })?
        .map_err(|message| MutationFailure { stage: "execution_error", message })
}

struct FixtureResources {
    hwnd: HWND,
    class: Vec<u16>,
    destroy_acknowledged: bool,
}

impl FixtureResources {
    fn destroy(&mut self) -> Result<(), String> {
        if !self.hwnd.is_invalid() {
            unsafe { DestroyWindow(self.hwnd) }.map_err(|error| error.to_string())?;
            self.hwnd = HWND::default();
            self.destroy_acknowledged = true;
        }
        Ok(())
    }

    fn close(&mut self) -> Result<JsonObject, String> {
        self.destroy()?;
        if !self.class.is_empty() {
            unsafe { UnregisterClassW(PCWSTR(self.class.as_ptr()), None) }
                .map_err(|error| error.to_string())?;
            self.class.clear();
        }
        Ok(json!({
            "destroyWindowAcknowledged": self.destroy_acknowledged,
            "unregisterClassAcknowledged": true, "resourceReleaseVerified": false,
        })
        .as_object()
        .cloned()
        .unwrap())
    }
}

impl Drop for FixtureResources {
    fn drop(&mut self) {
        if (!self.hwnd.is_invalid() || !self.class.is_empty())
            && let Err(error) = self.close()
        {
            eprintln!("visual wait fixture cleanup failed: {error}");
        }
    }
}

fn present_transition_fixture(hwnd: HWND) -> Result<(), String> {
    if !unsafe { InvalidateRect(Some(hwnd), None, false) }.as_bool()
        || !unsafe { UpdateWindow(hwnd) }.as_bool()
    {
        return Err("visual wait fixture paint failed".to_string());
    }
    // UpdateWindow runs WM_PAINT synchronously, but does not wait for composition.
    // Finish the drawing thread's batch and the pending present before notifying WGC's caller.
    if !unsafe { windows::Win32::Graphics::Gdi::GdiFlush() }.as_bool() {
        return Err("visual wait fixture GdiFlush failed".to_string());
    }
    unsafe { windows::Win32::Graphics::Dwm::DwmFlush() }
        .map_err(|err| format!("visual wait fixture DwmFlush failed: {err}"))
}

fn run_transition_fixture(
    revealed: bool,
    stop: Arc<AtomicBool>,
    ready: &mpsc::Sender<Result<isize, String>>,
    commands: mpsc::Receiver<FixtureCommand>,
) -> Result<JsonObject, String> {
    let _dpi = PrintFixtureDpi::enter(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let class: Vec<_> = format!("WcmVisualWaitTransition_{}\0", crate::result::trace_id())
        .encode_utf16()
        .collect();
    let definition = WNDCLASSW {
        lpfnWndProc: Some(transition_fixture_proc),
        lpszClassName: PCWSTR(class.as_ptr()),
        ..Default::default()
    };
    if unsafe { RegisterClassW(&definition) } == 0 {
        return Err("register visual wait fixture class failed".to_string());
    }
    let mut resources = FixtureResources {
        hwnd: HWND::default(),
        class,
        destroy_acknowledged: false,
    };
    resources.hwnd = unsafe {
        CreateWindowExW(
            WS_EX_NOACTIVATE,
            PCWSTR(resources.class.as_ptr()),
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            100,
            100,
            400,
            300,
            None,
            None,
            None,
            None,
        )
    }
    .map_err(|error| error.to_string())?;
    let hwnd = resources.hwnd;
    let marker_state = if revealed { 1 } else { 0 };
    unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, marker_state) };
    if unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } != marker_state {
        return Err("initial visual wait marker state did not match".to_string());
    }
    let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
    unsafe {
        SetWindowPos(
            hwnd,
            Some(HWND_BOTTOM),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )
    }
    .map_err(|error| error.to_string())?;
    present_transition_fixture(hwnd)?;
    ready
        .send(Ok(hwnd.0 as isize))
        .map_err(|error| error.to_string())?;
    let mut message = MSG::default();
    while !stop.load(Ordering::Acquire) {
        while !stop.load(Ordering::Acquire)
            && unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool()
        {
            let _ = unsafe { TranslateMessage(&message) };
            unsafe { DispatchMessageW(&message) };
        }
        if let Ok(command) = commands.try_recv() {
            let outcome = match command.mutation {
                FixtureMutation::Reveal => {
                    unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 1) };
                    if unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } != 1 {
                        Err("visual wait reveal acknowledgement failed".to_string())
                    } else if let Err(error) = present_transition_fixture(hwnd) {
                        Err(error)
                    } else {
                        Ok(json!({
                            "mutation": "reveal", "revealStateReadback": true,
                            "paintAcknowledged": true, "expectedResultVerified": false,
                        })
                        .as_object()
                        .cloned()
                        .unwrap())
                    }
                }
                FixtureMutation::Destroy => resources.destroy().map(|()| {
                    json!({
                        "mutation": "destroy", "destroyWindowAcknowledged": true,
                        "expectedResultVerified": false,
                    })
                    .as_object()
                    .cloned()
                    .unwrap()
                }),
            };
            let _ = command.reply.send(outcome);
        }
        thread::sleep(Duration::from_millis(5));
    }
    resources.close()
}

struct TransitionFixture {
    hwnd: HWND,
    commands: mpsc::Sender<FixtureCommand>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<Result<JsonObject, String>>>,
}

impl TransitionFixture {
    fn start(revealed: bool) -> Self {
        let (ready, receive_ready) = mpsc::channel();
        let (commands, receive_commands) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let worker = thread::spawn(move || {
            let result = run_transition_fixture(revealed, worker_stop, &ready, receive_commands);
            if let Err(error) = &result {
                let _ = ready.send(Err(error.clone()));
            }
            result
        });
        let mut fixture = Self {
            hwnd: HWND::default(),
            commands,
            stop,
            worker: Some(worker),
        };
        let raw = receive_ready
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .unwrap();
        fixture.hwnd = HWND(raw as *mut std::ffi::c_void);
        fixture
    }

    fn finish(&mut self) -> JsonObject {
        self.stop.store(true, Ordering::Release);
        let worker = self.worker.take().unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !worker.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(
            worker.is_finished(),
            "visual wait fixture cleanup exceeded three seconds"
        );
        worker.join().unwrap().unwrap()
    }
}

impl Drop for TransitionFixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let deadline = Instant::now() + Duration::from_secs(3);
            while !worker.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            if worker.is_finished() {
                if let outcome @ (Err(_) | Ok(Err(_))) = worker.join() {
                    eprintln!("visual wait fixture teardown failed: {outcome:?}");
                }
            } else {
                eprintln!("visual wait fixture teardown remains pending after three seconds");
            }
        }
    }
}

fn transition_input_tick() -> Option<u32> {
    let mut input = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetLastInputInfo(&mut input) }
        .as_bool()
        .then_some(input.dwTime)
}

fn checked_marker_pixels(frame: &InMemoryFrame, client: RECT) -> usize {
    let left = u32::try_from(client.left + 13 - frame.left).unwrap();
    let top = u32::try_from(client.top + 17 - frame.top).unwrap();
    assert!(left + 24 <= frame.width && top + 24 <= frame.height);
    (0..24)
        .flat_map(|y| (0..24).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            let channel = if x % 2 == 0 { 0 } else { 255 };
            let offset = (((top + y) * frame.width + left + x) * 4) as usize;
            frame.rgba[offset..offset + 4] == [channel, channel, channel, 255]
        })
        .count()
}

#[derive(Default)]
struct TransitionSamples {
    successful_captures: usize,
    captures: Vec<serde_json::Value>,
    mutation: Option<Result<JsonObject, MutationFailure>>,
    first_pixels: Option<CapturedPixels>,
}

impl TransitionSamples {
    fn command_receipt(&self, mutation: FixtureMutation) -> serde_json::Value {
        let stage = match &self.mutation {
            None => "not_triggered",
            Some(Err(error)) => error.stage,
            Some(Ok(_)) => "acknowledged",
        };
        // A queued command can still execute after a lost or late reply.
        let acknowledged = match stage {
            "reply_timeout" | "reply_disconnected" => None,
            _ => Some(stage == "acknowledged"),
        };
        json!({
            "command": match mutation {
                FixtureMutation::Reveal => "reveal", FixtureMutation::Destroy => "destroy",
            },
            "stage": stage, "sent": !matches!(stage, "not_triggered" | "send_disconnected"),
            "executionAcknowledged": acknowledged,
        })
    }

    fn mutation_failure_report(
        &self, condition: &str, command: &serde_json::Value, result: &JsonObject,
    ) -> serde_json::Value {
        // Keep the full provider and channel messages in live_visual_wait_transition only.
        let brief = |message: &str| message.chars().take(256).collect::<String>();
        let first_failure = self.captures.iter().find(|sample| sample.get("error").is_some());
        let first_failure = first_failure.map(|sample| {
            let mut failure = json!({ "error": {
                "code": sample["error"]["code"],
                "message": sample["error"]["message"].as_str().map(brief),
            }});
            for key in [
                "captureRoute", "captureStage", "captureAttempted", "captureProduced", "degradedReason",
                "windowMinimizedBefore", "windowMinimizedAfter", "windowStateChanged",
                "minimizedWakeAttempted", "minimizedWakeApplied", "wakeTargetIdentityPhase", "wakeTargetIdentityMatched",
                "zOrderLowered", "wakeZOrderAtBottom", "wakeZOrderAboveShell", "wakeZOrderBoundary",
                "wakeSettledZOrder", "wakeSettledMinimized", "wakeForegroundPreserved", "wakeCursorPreserved",
                "foregroundPreserved", "cursorPreserved", "sessionObservationReason", "backgroundSafe",
            ] {
                if let Some(value) = sample["capture"].get(key) {
                    failure[key] = value.clone();
                }
            }
            if let Some(message) = sample["capture"]["wakeError"].as_str() {
                failure["wakeError"] = json!(brief(message));
            }
            failure
        });
        let evidence = result.get("evidence");
        let error = result.get("error");
        let phase = if self.mutation.is_some() {
            "fixture_mutation"
        } else if first_failure.is_some() {
            "capture_before_mutation"
        } else {
            "wait_before_mutation"
        };
        json!({
            "condition": condition, "phase": phase, "fixtureCommand": command,
            "mutationError": self.mutation.as_ref().and_then(|r| r.as_ref().err()).map(|e| brief(&e.message)),
            "successfulCaptures": self.successful_captures, "firstFailedCapture": first_failure,
            "waitOk": result.get("ok"), "waitErrorCode": error.map(|e| &e["code"]),
            "waitErrorMessage": error.and_then(|e| e["message"].as_str()).map(brief),
            "attempts": evidence.map(|e| &e["attempts"]), "elapsedMs": evidence.map(|e| &e["elapsedMs"]),
            "conditionVerified": evidence.map(|e| &e["conditionVerified"]),
            "visualChangeObserved": evidence.map(|e| &e["visualChangeObserved"]),
            "windowStateChangeObserved": evidence.map(|e| &e["windowStateChangeObserved"]),
            "inputDispatchPerformed": false, "expectedResultVerified": false,
        })
    }
}

/// Retains one real frame; comparisons do not call the production diff implementation.
struct CapturedPixels {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl CapturedPixels {
    fn compare(&self, frame: &InMemoryFrame) -> serde_json::Value {
        let dimensions_match = self.width == frame.width && self.height == frame.height;
        let byte_counts_match = self.rgba.len() == frame.rgba.len();
        let (rgb_changed, alpha_changed) = if dimensions_match && byte_counts_match {
            let pairs = self
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .zip(frame.rgba.as_chunks::<4>().0.iter());
            let rgb_changed = pairs
                .clone()
                .filter(|(before, after)| before[..3] != after[..3])
                .count();
            let alpha_changed = pairs
                .filter(|(before, after)| before[3] != after[3])
                .count();
            (Some(rgb_changed), Some(alpha_changed))
        } else {
            (None, None)
        };
        json!({
            "comparisonScope": "same_capture_rgba_rgb_exact",
            "dimensionsMatch": dimensions_match, "byteCountsMatch": byte_counts_match,
            "comparedPixels": self.rgba.len() / 4,
            "rgbChangedPixels": rgb_changed, "alphaChangedPixels": alpha_changed,
        })
    }
}

fn baseline_failure_report(condition: &str, error: &ProviderError) -> serde_json::Value {
    let mut report = json!({
        "condition": condition, "phase": "baseline_capture", "waitStarted": false,
        "inputDispatchPerformed": false, "expectedResultVerified": false,
        "error": { "code": error.code, "message": error.message },
    });
    for key in [
        "captureRoute", "captureStage", "degradedReason", "wgcError", "wgcCleanupFailed",
        "captureAttempted", "captureProduced", "captureOutputDelivered", "captureReliable",
        "printWindowFallbackAttempted", "windowMinimizedBefore", "windowMinimizedAfter",
        "minimizedWakeAttempted", "minimizedWakeApplied", "foregroundPreserved", "cursorPreserved",
    ] {
        if let Some(value) = error.payload.get(key) {
            report[key] = value.clone();
        }
    }
    if let Some(worker) = error.payload.get("printWindowWorker") {
        report["printWindowCleanupPending"] = worker["cleanupPending"].clone();
    }
    report
}

fn assert_transition_capture_route<'a>(
    evidence: &'a serde_json::Value,
    route_field: &str,
) -> &'a str {
    let route = evidence[route_field]
        .as_str()
        .unwrap_or_else(|| panic!("missing transition capture route: {evidence:?}"));
    assert!(
        matches!(route, "wgc-d3d11" | "print-window"),
        "unsupported transition capture route: {route:?}"
    );
    for key in [
        "captureProduced",
        "captureFrameReadbackCompleted",
        "captureOutputDelivered",
        "captureReliable",
    ] {
        assert_eq!(evidence[key], json!(true), "{key}: {evidence:?}");
    }
    if route == "print-window" {
        assert!(
            matches!(
                evidence["degradedReason"].as_str(),
                Some("wgc_unavailable_used_print_window" | "wgc_black_frame_used_print_window")
            ),
            "PrintWindow must retain the WGC fallback reason: {evidence:?}"
        );
        assert!(
            evidence["wgcError"]
                .as_str()
                .is_some_and(|error| !error.is_empty())
        );
        assert_eq!(evidence["printWindowFallbackAttempted"], json!(true));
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
            json!(false)
        );
    }
    route
}

fn run_visual_wait_transition(condition: &str, mutation: FixtureMutation) {
    use base64::Engine as _;

    let frame_wait = condition == "frame_changed";
    let disappearance = matches!(mutation, FixtureMutation::Destroy);
    let _dpi = PrintFixtureDpi::enter(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let setup_before = SessionSnapshot::capture();
    let mut fixture = TransitionFixture::start(disappearance);
    let hash = crate::providers::window::hash_handle_from_hwnd(fixture.hwnd);
    let mut info = WINDOWINFO {
        cbSize: std::mem::size_of::<WINDOWINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetWindowInfo(fixture.hwnd, &mut info) }.unwrap();
    let baseline = capture_window_rgba_with_options(&hash, CaptureOptions::default())
        .unwrap_or_else(|error| {
            // Record the original failure even if joining the fixture also fails.
            eprintln!("visual_wait_failure={}", baseline_failure_report(condition, &error));
            let cleanup = fixture.finish();
            let present = unsafe { IsWindow(Some(fixture.hwnd)) }.as_bool();
            let session = SessionSnapshot::capture().observation_since(setup_before);
            panic!("visual_wait_baseline_failed={}", json!({
                "condition": condition, "code": error.code, "message": error.message,
                "fixtureCleanup": cleanup, "fixtureWorkerJoined": true,
                "windowPresentAfterCleanup": present,
                "setupToCleanupForegroundPreserved": session.foreground_preserved,
                "setupToCleanupCursorPreserved": session.cursor_preserved,
            }));
        });
    let baseline_marker_pixels = checked_marker_pixels(&baseline, info.rcClient);
    let query = if frame_wait {
        json!({ "windowHandleHash": hash, "minimizedStrategy": "background_wake" })
    } else if condition.starts_with("image_") {
        let rgba: Vec<_> = (0..24)
            .flat_map(|_| {
                (0..24).flat_map(|x| {
                    let channel = if x % 2 == 0 { 0 } else { 255 };
                    [channel, channel, channel, 255]
                })
            })
            .collect();
        let mut png = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png, 24, 24);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&rgba).unwrap();
            writer.finish().unwrap();
        }
        json!({
            "windowHandleHash": hash, "minimizedStrategy": "background_wake",
            "templateBase64": base64::engine::general_purpose::STANDARD.encode(png),
            "minScore": 1.0, "region": {
                "left": info.rcClient.left + 13 - baseline.left,
                "top": info.rcClient.top + 17 - baseline.top, "width": 24, "height": 24,
            },
        })
    } else {
        json!({
            "windowHandleHash": hash, "minimizedStrategy": "background_wake", "text": "HELLO",
        })
    };
    let _ = unsafe { ShowWindow(fixture.hwnd, SW_SHOWMINNOACTIVE) };
    let minimized_before = unsafe { IsIconic(fixture.hwnd) }.as_bool();
    let before = SessionSnapshot::capture();
    let input_before = transition_input_tick();
    let samples = Rc::new(RefCell::new(TransitionSamples::default()));
    let observed = Rc::clone(&samples);
    let commands = fixture.commands.clone();
    let scope = CaptureObserverScope::enter(
        hash,
        Box::new(move |result| {
            let mut samples = observed.borrow_mut();
            match result {
                Ok(frame) => {
                    samples.successful_captures += 1;
                    let pixel_comparison = if frame_wait {
                        samples
                            .first_pixels
                            .as_ref()
                            .map(|pixels| pixels.compare(frame))
                    } else {
                        None
                    };
                    if frame_wait && samples.first_pixels.is_none() {
                        samples.first_pixels = Some(CapturedPixels {
                            width: frame.width,
                            height: frame.height,
                            rgba: frame.rgba.clone(),
                        });
                    }
                    samples.captures.push(json!({
                    "capture": frame.capture_evidence(),
                    "independentlyCheckedMatchingMarkerPixels": checked_marker_pixels(frame, info.rcClient),
                    "independentPixelComparison": pixel_comparison,
                }));
                    if samples.successful_captures == 2 {
                        samples.mutation = Some(request_mutation(mutation, Duration::from_secs(2), |command| {
                            commands.send(command)
                        }));
                    }
                }
                Err(error) => samples.captures.push(json!({
                    "capture": error.payload,
                    "error": { "code": error.code, "message": error.message },
                })),
            }
        }),
    );
    let runtime = crate::runtime::Runtime::new(crate::types::RuntimeEnv::new());
    let mut args = json!({
        "condition": condition, "query": query, "timeoutMs": 6000,
        "intervalMs": 50, "evidenceLevel": "debug",
    });
    if frame_wait {
        args["minChangeRatio"] = json!(0.001);
        args["channelThreshold"] = json!(1);
    }
    let result = runtime.run_tool("observe.waitFor", &args);
    drop(scope);
    let after = SessionSnapshot::capture();
    let input_after = transition_input_tick();
    let window_present_after = unsafe { IsWindow(Some(fixture.hwnd)) }.as_bool();
    let minimized_after = window_present_after.then(|| unsafe { IsIconic(fixture.hwnd) }.as_bool());
    let samples = samples.borrow();
    let command = samples.command_receipt(mutation);
    if !samples.mutation.as_ref().is_some_and(Result::is_ok) {
        // Joining the window thread can itself fail. Keep the original wait and command outcome.
        let mut report = samples.mutation_failure_report(condition, &command, &result);
        report["independentMinimizedBefore"] = json!(minimized_before);
        report["independentMinimizedAfter"] = json!(minimized_after);
        report["windowPresentAfter"] = json!(window_present_after);
        report["foregroundBefore"] = json!(before.foreground);
        report["foregroundAfter"] = json!(after.foreground);
        report["cursorBefore"] = json!(before.cursor);
        report["cursorAfter"] = json!(after.cursor);
        report["inputTickBefore"] = json!(input_before);
        report["inputTickAfter"] = json!(input_after);
        eprintln!("visual_wait_failure={report}");
    }
    let cleanup = fixture.finish();
    let window_present_after_cleanup = unsafe { IsWindow(Some(fixture.hwnd)) }.as_bool();
    let after_cleanup = SessionSnapshot::capture();
    let input_after_cleanup = transition_input_tick();
    println!(
        "live_visual_wait_transition={}",
        json!({
            "condition": condition, "result": result, "captures": samples.captures,
            "successfulCaptures": samples.successful_captures, "fixtureCommand": command,
            "mutation": samples.mutation.as_ref().map(|r| r.as_ref().map_err(|e| &e.message)),
            "baselineCapture": baseline.capture_evidence(),
            "baselineMatchingMarkerPixels": baseline_marker_pixels,
            "independentMinimizedBefore": minimized_before, "independentMinimizedAfter": minimized_after,
            "windowPresentAfter": window_present_after, "windowPresentAfterCleanup": window_present_after_cleanup,
            "fixtureCleanup": cleanup, "fixtureWorkerJoined": true,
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
            "strictSessionAcceptancePerformed": false, "realApplicationAcceptancePerformed": false,
            "frameFreshnessVerified": false, "inputDispatchPerformed": false,
            "retainedRawComparisonBaselines": usize::from(samples.first_pixels.is_some()),
        })
    );
    assert!(!window_present_after_cleanup);
    assert_eq!(cleanup["destroyWindowAcknowledged"], json!(true));
    assert_eq!(cleanup["unregisterClassAcknowledged"], json!(true));
    assert!(samples.mutation.as_ref().is_some_and(Result::is_ok));
    assert_eq!(samples.first_pixels.is_some(), frame_wait);
    assert_eq!(
        baseline_marker_pixels,
        if disappearance { 576 } else { 288 }
    );
    assert!(minimized_before);
    let evidence = &result["evidence"];
    let first = &evidence[if frame_wait {
        "beforeCapture"
    } else {
        "firstVisualObservation"
    }];
    let latest = &evidence[if frame_wait {
        "afterCapture"
    } else {
        "latestVisualObservation"
    }];
    assert!(
        evidence["attempts"]
            .as_u64()
            .is_some_and(|attempts| attempts >= if frame_wait { 2 } else { 3 }),
        "{result:?}"
    );
    if frame_wait {
        assert_eq!(
            evidence["frameWaitObservationScope"],
            json!("capture_samples")
        );
        assert!(evidence.get("visualWaitObservationScope").is_none());
        assert_eq!(first, &samples.captures[0]["capture"]);
        assert_eq!(evidence["attempts"], json!(samples.captures.len() - 1));
        assert!(samples.captures[0]["independentPixelComparison"].is_null());
        let unchanged = &samples.captures[1]["independentPixelComparison"];
        assert_eq!(
            unchanged["comparisonScope"],
            json!("same_capture_rgba_rgb_exact")
        );
        assert_eq!(unchanged["dimensionsMatch"], json!(true));
        assert_eq!(unchanged["byteCountsMatch"], json!(true));
        assert_eq!(unchanged["rgbChangedPixels"], json!(0));
        assert_eq!(unchanged["alphaChangedPixels"], json!(0));
    } else {
        assert_eq!(
            evidence["visualWaitObservationScope"],
            json!("fixed_window_provider_samples")
        );
        assert!(evidence.get("frameWaitObservationScope").is_none());
    }
    assert_eq!(evidence["windowMinimizedBefore"], json!(true));
    assert_eq!(evidence["windowStateChangeObserved"], json!(true));
    for key in [
        "minimizedWakeAttempted",
        "minimizedWakeApplied",
        "wokeFromMinimized",
    ] {
        assert_eq!(evidence[key], json!(true), "{key}");
        assert_eq!(first[key], json!(true), "{key}");
        assert_eq!(latest[key], json!(false), "{key}");
    }
    assert_eq!(first["windowMinimizedBefore"], json!(true));
    assert_eq!(first["windowMinimizedAfter"], json!(false));
    assert_transition_capture_route(first, if frame_wait { "route" } else { "captureRoute" });
    if !frame_wait {
        assert_eq!(first["observationCompleted"], json!(true));
    }
    for key in ["dispatched", "verified"] {
        assert_eq!(evidence[key], json!(false), "{key}");
    }
    assert_eq!(
        evidence.get("visualChangeObserved"),
        Some(&if frame_wait && !disappearance {
            json!(true)
        } else {
            serde_json::Value::Null
        })
    );
    for sample in samples.captures.iter().take(2) {
        assert_transition_capture_route(&sample["capture"], "route");
        assert_eq!(
            sample["independentlyCheckedMatchingMarkerPixels"],
            json!(if disappearance { 576 } else { 288 })
        );
    }
    if disappearance {
        assert!(!window_present_after);
        assert_eq!(samples.successful_captures, 2);
        assert_eq!(result["ok"], json!(false));
        assert_eq!(result["error"]["code"], json!("target_not_found"));
        for key in ["code", "message"] {
            assert_eq!(latest["error"][key], result["error"][key], "{key}");
        }
        assert_eq!(latest["error"], samples.captures.last().unwrap()["error"]);
        assert_eq!(latest["captureRoute"], json!("none"));
        for key in [
            "captureAttempted",
            "captureProduced",
            "captureOutputDelivered",
            "observationCompleted",
        ] {
            assert_eq!(latest[key], json!(false), "{key}");
        }
        if frame_wait {
            assert_eq!(
                evidence["lastObservation"]["observationStatus"],
                json!("no_change_observed")
            );
            assert_eq!(
                evidence["lastObservation"]["visualChangeObserved"],
                json!(false)
            );
            assert_eq!(
                evidence["lastObservation"]["afterCapture"],
                samples.captures[1]["capture"]
            );
        } else {
            assert_eq!(first["observationStatus"], json!("found"));
            assert_eq!(
                evidence["lastObservation"]["observationStatus"],
                json!("found")
            );
            assert_eq!(
                evidence["lastObservation"]["latestVisualObservation"]["captureProduced"],
                json!(true)
            );
        }
        assert_eq!(evidence["windowMinimizedAfter"], serde_json::Value::Null);
        assert_eq!(evidence["windowStateChanged"], serde_json::Value::Null);
        assert_eq!(evidence["matched"], json!(false));
        assert_eq!(evidence["conditionVerified"], json!(false));
        assert_eq!(evidence["observationStatus"], json!("unavailable"));
    } else {
        assert!(window_present_after);
        assert_eq!(minimized_after, Some(false));
        assert_eq!(result["ok"], json!(true), "{result:?}");
        if frame_wait {
            assert_eq!(latest, &samples.captures.last().unwrap()["capture"]);
            assert_transition_capture_route(latest, "route");
            let comparison = &samples.captures.last().unwrap()["independentPixelComparison"];
            assert_eq!(comparison["dimensionsMatch"], json!(true));
            assert_eq!(comparison["byteCountsMatch"], json!(true));
            assert_eq!(comparison["alphaChangedPixels"], json!(0));
            let changed = comparison["rgbChangedPixels"].as_u64().unwrap();
            let pixels = comparison["comparedPixels"].as_u64().unwrap();
            assert!(changed >= 288);
            let diff = &result["data"]["diff"];
            assert_eq!(diff["changedPixels"], json!(changed));
            assert_eq!(diff["sampledPixels"], json!(pixels));
            assert!(
                (diff["changedRatio"].as_f64().unwrap() - changed as f64 / pixels as f64).abs()
                    < 1e-12
            );
            assert_eq!(result["data"]["lastObservation"]["diff"], *diff);
            assert_eq!(result["data"]["visualChangeObserved"], json!(true));
        } else {
            assert_eq!(first["observationStatus"], json!("not_found"));
            assert_eq!(first["error"]["code"], json!("target_not_found"));
            assert_eq!(latest["observationStatus"], json!("found"));
            assert_transition_capture_route(latest, "captureRoute");
        }
        assert_eq!(
            samples.captures.last().unwrap()["independentlyCheckedMatchingMarkerPixels"],
            json!(576)
        );
        for destination in [&result["data"], evidence] {
            assert_eq!(destination["windowMinimizedBefore"], json!(true));
            assert_eq!(destination["windowMinimizedAfter"], json!(false));
            assert_eq!(destination["windowStateChanged"], json!(true));
            assert_eq!(destination["conditionVerified"], json!(true));
            assert_eq!(destination["matched"], json!(true));
            assert_eq!(destination["verified"], json!(false));
            assert_eq!(destination["dispatched"], json!(false));
        }
        if frame_wait {
            assert_eq!(evidence["observationStatus"], json!("condition_met"));
        } else if condition == "image_present" {
            assert_eq!(result["data"]["score"], json!(1.0));
        } else {
            assert!(
                result["data"]["target"]["text"]
                    .as_str()
                    .unwrap()
                    .split_whitespace()
                    .collect::<String>()
                    .contains("HELLO")
            );
        }
    }
}

#[test]
fn live_background_dispatch_stops_if_target_minimizes_after_baseline() {
    let _dpi = PrintFixtureDpi::enter(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let mut fixture = TransitionFixture::start(false);
    let hwnd = fixture.hwnd;
    let hash = crate::providers::window::hash_handle_from_hwnd(hwnd);
    let scope = CaptureObserverScope::enter(hash.clone(), Box::new(move |result| {
        if result.is_ok() {
            let _ = unsafe { ShowWindow(hwnd, SW_SHOWMINNOACTIVE) };
        }
    }));
    let runtime = crate::runtime::Runtime::new(crate::types::RuntimeEnv::new());
    let before = SessionSnapshot::capture();
    let result = runtime.run_tool("action.interact", &json!({
        "executionMode":"background", "action":"pressKey", "key":"Enter",
        "windowHandleHash":hash, "minimizedStrategy":"report_only", "verifyVisualChange":true,
    }));
    drop(scope);
    let minimized = unsafe { IsIconic(hwnd) }.as_bool();
    let after = SessionSnapshot::capture();
    let cleanup = fixture.finish();
    let ev = &result["evidence"];
    println!("baseline_minimize={ev} before={before:?} after={after:?} cleanup={cleanup:?}");
    assert_eq!(cleanup["destroyWindowAcknowledged"], true);
    assert_eq!(cleanup["unregisterClassAcknowledged"], true);
    assert!(minimized);
    assert_eq!(result["ok"], false);
    assert_eq!(ev["degradedReason"], "target_minimized_during_baseline");
    assert_eq!(ev["windowMinimizedAtBaselineRecheck"], true);
    assert_eq!(ev["minimizedStrategy"], "report_only");
    assert_eq!(ev["minimizedWakeAttempted"], false);
    assert_eq!(ev["backgroundSafe"], true);
    assert_eq!(ev["dispatchPrimitiveAcknowledgements"], 0);
    assert_eq!(ev["observationCompleted"], false);
    assert_eq!(ev.get("visualChangeObserved"), Some(&serde_json::Value::Null));
    assert_eq!(ev["verification"]["reason"], "target_minimized_during_baseline");
    assert_eq!(ev["verification"]["beforeCapture"]["windowMinimizedAfter"], false);
    assert_eq!(ev["windowMinimizedAfter"], true);
    assert_eq!(ev["windowStateChanged"], true);
    assert_eq!(ev["dispatchPrimitiveAttempts"], 0);
    assert_eq!(ev["dispatched"], false);
    assert_eq!(ev["verified"], false);
    assert_eq!(ev["foregroundPreserved"], true);
    assert_eq!(ev["cursorPreserved"], true);
    assert_eq!(before, after);
}

#[test]
fn live_visual_wait_transition_image_present_retains_initial_wake() {
    run_visual_wait_transition("image_present", FixtureMutation::Reveal);
}

#[test]
fn live_visual_wait_transition_text_present_retains_initial_wake() {
    run_visual_wait_transition("text_present", FixtureMutation::Reveal);
}

#[test]
fn live_visual_wait_transition_image_absent_rejects_disappeared_window() {
    run_visual_wait_transition("image_absent", FixtureMutation::Destroy);
}

#[test]
fn live_visual_wait_transition_text_absent_rejects_disappeared_window() {
    run_visual_wait_transition("text_absent", FixtureMutation::Destroy);
}

#[test]
fn live_frame_wait_transition_matches_drawn_pixels_and_retains_initial_wake() {
    run_visual_wait_transition("frame_changed", FixtureMutation::Reveal);
}

#[test]
fn live_frame_wait_transition_window_loss_retains_baseline_and_failure() {
    run_visual_wait_transition("frame_changed", FixtureMutation::Destroy);
}

#[test]
fn visual_mutation_command_distinguishes_queued_unknown_and_completed_results() {
    let mutation = FixtureMutation::Reveal;
    let mut samples = TransitionSamples::default();
    let receipt = samples.command_receipt(mutation);
    assert_eq!(receipt["stage"], "not_triggered");
    assert_eq!(receipt["sent"], false);

    let (sender, commands) = mpsc::channel();
    // Leave the command queued. Timeout cannot establish whether the worker will execute it.
    samples.mutation = Some(request_mutation(mutation, Duration::ZERO, |cmd| sender.send(cmd)));
    let receipt = samples.command_receipt(mutation);
    assert_eq!(receipt["stage"], "reply_timeout");
    let report = samples.mutation_failure_report("image_present", &receipt, &JsonObject::new());
    assert_eq!(report["phase"], "fixture_mutation");
    assert!(report["fixtureCommand"]["executionAcknowledged"].is_null());
    assert_eq!(receipt["sent"], true);
    assert!(receipt["executionAcknowledged"].is_null());
    assert!(commands.try_recv().unwrap().reply.send(Ok(JsonObject::new())).is_err());
    drop(commands);
    samples.mutation = Some(request_mutation(mutation, Duration::ZERO, |cmd| sender.send(cmd)));
    let receipt = samples.command_receipt(mutation);
    assert_eq!(receipt["stage"], "send_disconnected");
    assert_eq!(receipt["sent"], false);

    for (reply, stage, acknowledgment) in [
        (None, "reply_disconnected", None),
        (Some(Err("paint failed".to_owned())), "execution_error", Some(false)),
        (Some(Ok(JsonObject::new())), "acknowledged", Some(true)),
    ] {
        samples.mutation = Some(request_mutation(mutation, Duration::from_secs(1), |cmd| {
            if let Some(reply) = reply {
                cmd.reply.send(reply).unwrap();
            }
            Ok(())
        }));
        let receipt = samples.command_receipt(mutation);
        assert_eq!(receipt["stage"], stage);
        assert_eq!(receipt["sent"], true);
        assert_eq!(receipt["executionAcknowledged"], json!(acknowledgment));
    }
}

#[test]
fn visual_mutation_failure_keeps_first_capture_failure_and_single_frame_early_exit() {
    let mut samples = TransitionSamples::default();
    let command = samples.command_receipt(FixtureMutation::Destroy);
    let result = json!({
        "ok": false, "error": { "code": "provider_unavailable", "message": "失".repeat(4096) },
        "evidence": { "attempts": 0, "windowStateChangeObserved": true },
    });
    samples.captures.push(json!({
        "capture": { "degradedReason": "minimized_wake_failed", "wakeCursorPreserved": false,
            "wakeForegroundPreserved": null, "printWindowWorker": "x".repeat(8192) },
        "error": { "code": "provider_unavailable", "message": "wake failed" },
    }));
    samples.captures.push(json!({ "error": { "code": "later" } }));
    let report = samples.mutation_failure_report("frame_changed", &command, result.as_object().unwrap());
    assert_eq!(report["phase"], "capture_before_mutation");
    assert_eq!(report["firstFailedCapture"]["degradedReason"], "minimized_wake_failed");
    assert_eq!(report["successfulCaptures"], 0);
    assert_eq!(report["fixtureCommand"]["command"], "destroy");
    assert_eq!(report["fixtureCommand"]["sent"], false);
    assert_eq!(report["firstFailedCapture"]["error"]["message"], "wake failed");
    assert_eq!(report["firstFailedCapture"]["wakeCursorPreserved"], false);
    assert_eq!(report["firstFailedCapture"].get("wakeForegroundPreserved"), Some(&json!(null)));
    assert_eq!(report["windowStateChangeObserved"], true);
    assert!(report.to_string().len() < 2048);
    assert_eq!(result["error"]["message"], "失".repeat(4096));

    samples.captures = vec![json!({ "capture": { "captureProduced": true } })];
    samples.successful_captures = 1;
    let early = json!({"ok": true, "evidence": {"attempts": 1, "conditionVerified": true}});
    let report = samples.mutation_failure_report("text_absent", &command, early.as_object().unwrap());
    assert_eq!(report["phase"], "wait_before_mutation");
    assert_eq!(report["successfulCaptures"], 1);
    assert!(report["firstFailedCapture"].is_null());
    assert_eq!(report["conditionVerified"], true);
    assert_eq!(report["expectedResultVerified"], false);
}

#[test]
fn visual_mutation_failure_distinguishes_cursor_change_from_lost_shell_boundary() {
    let mut capture = json!({
        "degradedReason": "minimized_wake_failed", "captureAttempted": false,
        "minimizedWakeApplied": true, "windowStateChanged": true,
        "wakeTargetIdentityMatched": true, "wakeTargetIdentityPhase": "readback",
        "zOrderLowered": true, "wakeZOrderAtBottom": false, "wakeZOrderAboveShell": true,
        "wakeZOrderBoundary": "immediate_shell_predecessor", "wakeForegroundPreserved": true,
        "wakeCursorPreserved": false, "sessionObservationReason": "user_session_changed_during_operation",
    });
    let report_for = |capture: &serde_json::Value| {
        let mut samples = TransitionSamples::default();
        samples.captures.push(json!({
            "capture": capture, "error": { "code": "provider_unavailable", "message": "wake failed" },
        }));
        let command = samples.command_receipt(FixtureMutation::Reveal);
        let result = json!({"ok": false, "evidence": {"windowStateChangeObserved": true}});
        let report = samples.mutation_failure_report("frame_changed", &command, result.as_object().unwrap());
        assert_eq!(report["successfulCaptures"], 0);
        assert_eq!(report["fixtureCommand"]["sent"], false);
        assert_eq!(report["windowStateChangeObserved"], true);
        assert_eq!(report["expectedResultVerified"], false);
        let failure = &report["firstFailedCapture"];
        assert_eq!(failure["zOrderLowered"], true);
        assert_eq!(failure["wakeZOrderAtBottom"], false);
        assert_eq!(failure["wakeZOrderAboveShell"], true);
        assert_eq!(failure["wakeZOrderBoundary"], "immediate_shell_predecessor");
        failure.clone()
    };
    let initial = report_for(&capture);
    assert_eq!(initial["wakeTargetIdentityPhase"], "readback");
    assert_eq!(initial["wakeCursorPreserved"], false);
    assert_eq!(initial["sessionObservationReason"], "user_session_changed_during_operation");
    assert!(initial.get("wakeSettledZOrder").is_none());
    assert!(initial.get("wakeSettledMinimized").is_none());

    capture.as_object_mut().unwrap().remove("sessionObservationReason");
    capture["wakeTargetIdentityPhase"] = json!("after_settle");
    capture["wakeCursorPreserved"] = json!(true);
    capture["wakeSettledZOrder"] = json!({"atBottom": false, "aboveShell": false, "boundary": "unconfirmed"});
    capture["wakeSettledMinimized"] = json!(true);
    capture["wakeError"] = json!("失".repeat(4096));
    let settled = report_for(&capture);
    assert_eq!(settled["wakeTargetIdentityPhase"], "after_settle");
    assert_eq!(settled["wakeCursorPreserved"], true);
    assert!(settled.get("sessionObservationReason").is_none());
    assert_eq!(settled["wakeSettledZOrder"], capture["wakeSettledZOrder"]);
    assert_eq!(settled["wakeSettledMinimized"], true);
    assert_eq!(settled["wakeError"], "失".repeat(256));
}

#[test]
fn baseline_failure_report_keeps_capture_and_cleanup_errors_without_full_worker_logs() {
    let mut error = ProviderError::unavailable("fixture capture failed");
    error.payload = json!({
        "captureRoute": "print-window", "captureStage": "print_window_worker",
        "wgcError": "WGC unavailable", "captureProduced": false,
        "foregroundPreserved": null, "cursorPreserved": false,
        "printWindowWorker": { "cleanupPending": true, "details": "x".repeat(8192) },
    }).as_object().unwrap().clone();
    let report = baseline_failure_report("text_absent", &error);
    assert_eq!(report["error"]["message"], error.message);
    assert_eq!(report["captureRoute"], "print-window");
    assert_eq!(report["wgcError"], "WGC unavailable");
    assert_eq!(report["printWindowCleanupPending"], true);
    assert_eq!(report["waitStarted"], false);
    assert_eq!(report["expectedResultVerified"], false);
    assert_eq!(report.get("foregroundPreserved"), Some(&serde_json::Value::Null));
    assert_eq!(report["cursorPreserved"], false);
    assert!(report.get("printWindowWorker").is_none());
    assert!(report.to_string().len() < 1024);
}

#[test]
fn visual_capture_completion_observer_scopes_target_recursion_and_unwinding() {
    let result = Err(ProviderError::unavailable(
        "controlled observer-only sample",
    ));
    let calls = Rc::new(RefCell::new(0));
    let observed = Rc::clone(&calls);
    let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _scope = CaptureObserverScope::enter(
            "owned-target".to_string(),
            Box::new(move |result| {
                *observed.borrow_mut() += 1;
                notify_capture_completed("owned-target", result);
            }),
        );
        notify_capture_completed("another-target", &result);
        notify_capture_completed("owned-target", &result);
        assert_eq!(*calls.borrow(), 1);
        panic!("controlled capture observer unwind");
    }));
    assert!(unwind.is_err());
    notify_capture_completed("owned-target", &result);
    assert_eq!(*calls.borrow(), 1);
    let _scope = CaptureObserverScope::enter("next-target".to_string(), Box::new(|_| {}));
}
