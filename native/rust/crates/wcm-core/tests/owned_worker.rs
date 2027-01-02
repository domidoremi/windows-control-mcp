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
        Some("--worker-startup-fixture") => {
            assert_eq!(args.len(), 1);
            windows_test::worker_startup_fixture();
        }
        Some("--cleanup-receipt-fixture") => {
            assert_eq!(args.len(), 1);
            windows_test::cleanup_receipt_fixture();
        }
        Some("--capture-close-fixture") => {
            assert_eq!(args.len(), 1);
            windows_test::capture_close_fixture();
        }
        Some("--toggle-readback-fixture") => {
            assert_eq!(args.len(), 1);
            windows_test::toggle_readback_fixture();
        }
        Some("--value-readback-fixture") => {
            assert_eq!(args.len(), 1);
            windows_test::value_readback_fixture();
        }
        Some("--document-readback-fixture") => {
            assert_eq!(args.len(), 1);
            windows_test::document_readback_fixture();
        }
        Some("--selection-readback-fixture") => {
            assert_eq!(args.len(), 1);
            windows_test::selection_readback_fixture();
        }
        Some("--scroll-readback-fixture") => {
            assert_eq!(args.len(), 1);
            windows_test::scroll_readback_fixture();
        }
        Some("--scroll-into-view-fixture") => {
            assert_eq!(args.len(), 1);
            windows_test::scroll_into_view_fixture();
        }
        Some("--subtree-list-fixture") => {
            assert_eq!(args.len(), 1);
            windows_test::subtree_list_fixture();
        }
        Some("--scroll-state-fixture") => {
            assert_eq!(args.len(), 1);
            windows_test::scroll_state_fixture();
        }
        Some("--scroll-percent-fixture") => {
            assert_eq!(args.len(), 1);
            windows_test::scroll_percent_fixture();
        }
        Some("--window-bounds-fixture") => {
            assert_eq!(args.len(), 1);
            windows_test::window_bounds_fixture();
        }
        Some("--set-toggle-state-fixture") => {
            assert_eq!(args.len(), 1);
            windows_test::set_toggle_state_fixture();
        }
        Some("--workflow-form-binding-fixture") => {
            assert_eq!(args.len(), 1);
            windows_test::workflow_form_binding_fixture();
        }
        Some("--physical-cursor-fixture") => windows_test::cursor_fixture(),
        Some("--frame-comparison-fixture") => {
            assert_eq!(args.len(), 1);
            windows_test::frame_comparison_fixture();
        }
        Some("--read-only-region-fixture") => {
            assert_eq!(args.len(), 1);
            windows_test::read_only_region_fixture();
        }
        Some("--wake-receipt-fixture") => {
            assert_eq!(args.len(), 1);
            windows_test::wake_receipt_fixture();
        }
        Some("--wake-frame-fixture") => {
            assert_eq!(args.len(), 1);
            windows_test::wake_frame_fixture();
        }
        _ => windows_test::acceptance(),
    }
}

#[cfg(not(windows))]
fn main() {
    println!("Owned desktop worker integration requires Windows.");
}

#[cfg(windows)]
mod windows_test {
    use std::cell::RefCell;
    use std::thread;
    use std::time::{Duration, Instant};

    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use serde_json::{Value, json};
    use wcm_core::{Runtime, types::RuntimeEnv};
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, COLOR_WINDOW, CreateSolidBrush, DeleteObject, EndPaint, FillRect,
        GdiFlush, GdiGetBatchLimit, GdiSetBatchLimit, GetSysColorBrush, GetUpdateRect, HBRUSH, HDC, InvalidateRect, PAINTSTRUCT, RDW_ALLCHILDREN,
        RDW_ERASE, RDW_INVALIDATE, RDW_UPDATENOW, RedrawWindow,
    };
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_ENUMERATE, DESKTOP_READOBJECTS,
        DESKTOP_WRITEOBJECTS, EnumDesktopWindows, GetThreadDesktop, GetUserObjectInformationW,
        HDESK, OpenDesktopW, SetThreadDesktop, UOI_IO,
    };
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Controls::SetWindowTheme;
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows::Win32::UI::HiDpi::{
        AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        DPI_AWARENESS_CONTEXT_UNAWARE,
        GetThreadDpiAwarenessContext, SetThreadDpiAwarenessContext,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        BM_GETCHECK, BS_AUTOCHECKBOX, CreateWindowExW, DefWindowProcW, DispatchMessageW, ES_READONLY, GetClientRect, GetPhysicalCursorPos, GetDlgItem,
        GetForegroundWindow, GetMessageW, GetWindow, GetWindowInfo, GetWindowThreadProcessId,
        GW_HWNDLAST, HMENU, HWND_BOTTOM, HWND_TOP, LB_ADDSTRING,
        LB_GETCURSEL, LB_GETTOPINDEX, LBS_NOTIFY, MSG, RegisterClassW, SMTO_ABORTIFHUNG,
        SMTO_BLOCK, SW_MINIMIZE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_NOZORDER, SendMessageTimeoutW, SendMessageW, SetWindowPos, SetWindowTextW, ShowWindow,
        TranslateMessage, WINDOW_STYLE, WM_COMMAND, WM_GETTEXT,
        WM_APP, WM_NCDESTROY, WM_PAINT, WM_PRINT, WM_PRINTCLIENT, WM_WINDOWPOSCHANGING, WINDOWINFO, WINDOWPOS, WNDCLASSW, WS_BORDER,
        WS_CHILD, WS_CLIPCHILDREN, WS_EX_NOACTIVATE, WS_EX_TOPMOST, WS_OVERLAPPEDWINDOW, WS_VISIBLE, WS_VSCROLL,
    };
    use windows::core::{BOOL, PCWSTR};

    const TITLE: &str = "Wcm owned worker fixture ready";
    const CLICKED: &str = "Wcm owned worker fixture clicked";
    const EDIT_ID: i32 = 78;
    const LIST_ID: i32 = 79;
    const LIST_LABEL_ID: i32 = 81;
    const READ_ONLY_ID: i32 = 80;
    const CHECKBOX_ID: i32 = 82;
    const DOCUMENT_ID: i32 = 83;
    const EMPTY_DOCUMENT_ID: i32 = 84;
    const DOCUMENT_TEXT: &str = "A😀中文\r\nsecond 😀line";
    const SELECTED_DOCUMENT_TEXT: &str = "second 😀";
    const EDIT_INITIAL: &str = "Initial owned text";
    const EDIT_VALUE: &str = "Owned value 中文";
    const READ_ONLY_VALUE: &str = "Read-only owned text";
    const LIST_NAME: &str = "Item 02";
    const SELECTED_INDEX: isize = 2;
    const REJECT_BOTTOM_MESSAGE: u32 = WM_APP + 49;
    const PREPARE_FRAME_MESSAGE: u32 = WM_APP + 50;
    const READ_PAINT_PROGRESS_MESSAGE: u32 = WM_APP + 51;

    #[derive(Default)]
    struct FixturePaintProgress {
        // WM_PAINT, WM_PRINT, WM_PRINTCLIENT; callback entries and returns.
        callbacks: [[usize; 2]; 3],
        label_callbacks: [[usize; 2]; 3],
        original_gdi_batch_limit: u32,
        explicit_flush_attempts: usize,
        explicit_flush_acknowledgements: usize,
    }

    thread_local! {
        static FIXTURE_PAINT_PROGRESS: RefCell<FixturePaintProgress> =
            RefCell::new(FixturePaintProgress::default());
    }

    fn record_fixture_paint_callback(message: u32, returned: bool) {
        let index = match message {
            WM_PAINT => 0,
            WM_PRINT => 1,
            WM_PRINTCLIENT => 2,
            _ => return,
        };
        FIXTURE_PAINT_PROGRESS.with(|progress| {
            let mut progress = progress.borrow_mut();
            let count = &mut progress.callbacks[index][usize::from(returned)];
            *count = count.saturating_add(1);
        });
    }

    fn flush_fixture_paint_batch() -> bool {
        FIXTURE_PAINT_PROGRESS.with(|progress| {
            let mut progress = progress.borrow_mut();
            progress.explicit_flush_attempts = progress.explicit_flush_attempts.saturating_add(1);
        });
        let acknowledged = unsafe { GdiFlush() }.as_bool();
        if acknowledged {
            FIXTURE_PAINT_PROGRESS.with(|progress| {
                let mut progress = progress.borrow_mut();
                progress.explicit_flush_acknowledgements =
                    progress.explicit_flush_acknowledgements.saturating_add(1);
            });
        }
        acknowledged
    }

    fn call(runtime: &Runtime, args: Value) -> Value {
        Value::Object(runtime.run_tool("isolation.session", &args))
    }

    fn good(runtime: &Runtime, args: Value) -> Value {
        let result = call(runtime, args);
        assert_eq!(result["ok"], json!(true), "{result}");
        result
    }

    fn setup_receipt(result: &Value) -> Value {
        let parent = if result["ok"] == true { &result["data"] } else { &result["evidence"] };
        let mut record = json!({
            "resultOk":result["ok"], "errorCode":result["error"]["code"], "durationMs":result["durationMs"],
            "windowCount":parent["windows"].as_array().map(Vec::len),
        });
        for key in [
            "requestSubmitted", "requestCompleted", "requestExecutionStarted", "requestExpiredBeforeExecution",
            "availablePhysicalBytes", "memoryLimitMiB", "workerRequestSubmitted", "workerRequestCompleted",
            "workerReady", "processResumeAcknowledged", "dispatched", "visualChangeObserved", "verified",
            "foregroundPreserved", "cursorPreserved", "backgroundSafe", "cleanupPending",
        ] {
            record[key] = parent[key].clone();
        }
        record
    }

    fn setup_call(runtime: &Runtime, args: Value) -> Value {
        let action = args["action"].clone();
        let result = call(runtime, args);
        assert!(result["ok"] == true, "Owned fixture {action} failed: {}; message={}", setup_receipt(&result), result["error"]["message"]);
        result
    }

    #[derive(Clone, Copy, Default)]
    struct SessionEndpoint {
        foreground: Option<isize>,
        cursor: Option<(i32, i32)>,
        input_tick: Option<u32>,
    }

    impl SessionEndpoint {
        fn capture() -> Self {
            use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
            let foreground = wcm_core::providers::window::foreground_hwnd_raw();
            let cursor = wcm_core::providers::window::cursor_pos();
            let mut info = LASTINPUTINFO {
                cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, ..Default::default()
            };
            let input_tick = unsafe { GetLastInputInfo(&mut info) }.as_bool().then_some(info.dwTime);
            Self { foreground: (foreground != 0).then_some(foreground), cursor, input_tick }
        }
    }

    fn session_stage_observation(
        stage: &str, elapsed_ms: u128, before: SessionEndpoint, after: SessionEndpoint,
    ) -> Value {
        json!({
            "stage":stage,"elapsedMs":elapsed_ms,
            "foregroundBefore":before.foreground,"foregroundAfter":after.foreground,
            "cursorBefore":before.cursor,"cursorAfter":after.cursor,
            "foregroundPreserved":before.foreground.zip(after.foreground).map(|(a,b)| a == b),
            "cursorPreserved":before.cursor.zip(after.cursor).map(|(a,b)| a == b),
            "lastInputTickBefore":before.input_tick,"lastInputTickAfter":after.input_tick,
            "lastInputTickChanged":before.input_tick.zip(after.input_tick).map(|(a,b)| a != b),
            "lastInputTickObservationScope":"session_snapshot_not_input_origin_or_continuity",
            "cursorCoordinateUnits":"physical_pixels","cursorSamplingApi":"GetPhysicalCursorPos",
            "cursorSampleDpiAwareness":"per_monitor_v2",
            "observationScope":"adjacent_read_only_fixture_session_endpoints",
            "samplingInputDispatched":false,"samplingDesktopSwitchAttempted":false,
            "causeEstablished":false,"strictSessionAcceptancePerformed":false,
        })
    }

    fn record_session_stage(stage: &str, started: Instant, previous: &mut SessionEndpoint) {
        let after = SessionEndpoint::capture();
        println!("owned-session-stage={}", session_stage_observation(
            stage, started.elapsed().as_millis(), *previous, after,
        ));
        *previous = after;
    }

    fn close_receipt(
        result: &Value, attempt: &str, before: SessionEndpoint, after: SessionEndpoint,
    ) -> Value {
        let section = if result["ok"] == true { "data" } else { "evidence" };
        let parent = &result[section];
        let mut record = json!({
            "attempt":attempt, "fixtureUnwinding":thread::panicking(),
            "resultOk":result["ok"], "errorCode":result["error"]["code"],
            "durationMs":result["durationMs"], "responseSection":section,
            "workerCleanupErrorCode":parent["workerCleanupFailure"]["errorCode"],
            "workerCleanup":{},
            "fixtureSessionObservation":{
                "foregroundBeforeSampled":before.foreground.is_some(),
                "foregroundAfterSampled":after.foreground.is_some(),
                "foregroundPreserved":before.foreground.zip(after.foreground).map(|(a,b)| a == b),
                "cursorBefore":before.cursor, "cursorAfter":after.cursor,
                "cursorPreserved":before.cursor.zip(after.cursor).map(|(a,b)| a == b),
                "cursorCoordinateUnits":"physical_pixels",
                "lastInputTickChanged":before.input_tick.zip(after.input_tick).map(|(a,b)| a != b),
                "causeEstablished":false, "strictSessionAcceptancePerformed":false,
            },
        });
        // Exclude process/session IDs, captured stderr and unrelated earlier operations.
        for key in [
            "requestSubmitted", "requestCompleted", "requestExecutionStarted", "dispatched",
            "dispatchPrimitiveAttempts", "dispatchPrimitiveAcknowledgements", "visualChangeObserved",
            "verified", "foregroundPreserved", "cursorPreserved", "backgroundSafe",
            "cleanupAttempted", "cleanupPending", "closed", "alreadyClosed", "processCleanupVerified",
            "activeJobProcessesBeforeClose", "activeJobProcessesBeforeTermination", "activeJobProcesses",
            "desktopHandleClosed", "workerProcessAlive", "workerProcessHandleRetained",
        ] {
            record[key] = parent[key].clone();
        }
        for key in [
            "workerStopAttempted", "workerTerminationAttempted", "workerTerminationAcknowledged",
            "workerTerminationPreviouslyAcknowledged", "workerExitObservedBeforeJobCleanup", "workerExitObserved",
            "workerExitCode", "workerIoReleased", "workerRequestThreadReleased", "workerStderrThreadReleased",
            "workerRequestThreadPanicked", "workerStderrThreadPanicked",
        ] {
            record["workerCleanup"][key] = parent["workerCleanup"][key].clone();
        }
        record
    }

    fn pending_close_retry(first: &Value, id: &str) -> bool {
        let evidence = &first["evidence"];
        first["ok"] == false && evidence["action"] == "close"
            && evidence["sessionId"] == id && evidence["cleanupPending"] == true
    }

    fn close_with_retry(id: &str, mut close: impl FnMut(&'static str) -> Value) -> Value {
        let first = close("initial");
        if pending_close_retry(&first, id) {
            // Only retry pending cleanup. A successful retry cannot pass the original check.
            close("cleanup_retry");
        }
        first
    }

    struct SessionCloseGuard<F: FnOnce() -> Value>(Option<F>);

    impl<F: FnOnce() -> Value> SessionCloseGuard<F> {
        // The caller takes responsibility for closing the successfully initialized session.
        fn handoff(mut self) {
            self.0 = None;
        }

        fn close(mut self) -> Value {
            // Disarm before calling the provider or asserting the first result.
            let first = self.0.take().unwrap()();
            assert_eq!(first["ok"], true, "initial close failed; see owned-session-close receipts");
            first
        }
    }

    impl<F: FnOnce() -> Value> Drop for SessionCloseGuard<F> {
        fn drop(&mut self) {
            // Closing must not replace the original acceptance failure.
            if let Some(close) = self.0.take()
                && std::panic::catch_unwind(std::panic::AssertUnwindSafe(close)).is_err()
            {
                use std::io::Write;
                let _ = writeln!(std::io::stderr(), "owned-session-close panicked during cleanup");
            }
        }
    }

    fn owned_session_guard<'a>(runtime: &'a Runtime, id: &'a str) -> SessionCloseGuard<impl FnOnce() -> Value + 'a> {
        SessionCloseGuard(Some(move || close_with_retry(id, |attempt| {
            let before = SessionEndpoint::capture();
            let result = call(runtime, json!({"action":"close","sessionId":id}));
            let after = SessionEndpoint::capture();
            let receipt = close_receipt(&result, attempt, before, after);
            if thread::panicking() {
                use std::io::Write;
                let _ = writeln!(std::io::stdout(), "owned-session-close={receipt}");
            } else {
                println!("owned-session-close={receipt}");
            }
            result
        })))
    }

    pub(super) fn cleanup_receipt_fixture() {
        let partial = invoke_receipt(&json!({"ok":false,"error":{"code":"timeout"},"evidence":{
            "sessionId":"fixture-only", "workerRequestSubmitted":true, "workerRequestCompleted":false,
            "dispatched":null, "dispatchPrimitiveAttempts":1, "dispatchPrimitiveAcknowledgements":0,
            "visualChangeObserved":null, "verified":false, "cursorPreserved":false,
            "workerResult":{"title":"fixture-only", "windowStateChanged":true, "pngBase64":"fixture-only"}
        }}));
        assert_eq!(partial["errorCode"], "timeout");
        assert_eq!(partial["workerRequestCompleted"], false);
        assert_eq!(partial.get("dispatched"), Some(&Value::Null));
        assert_eq!(partial["dispatchPrimitiveAttempts"], 1);
        assert_eq!(partial["dispatchPrimitiveAcknowledgements"], 0);
        assert_eq!(partial["windowStateChanged"], true);
        assert_eq!(partial["cursorPreserved"], false);
        assert_eq!(partial["verified"], false);
        assert_eq!(partial.get("visualChangeObserved"), Some(&Value::Null));
        assert_eq!(partial.get("expectedTitleObserved"), Some(&Value::Null));
        assert_eq!(partial.get("expectedMarkerResultVerified"), Some(&Value::Null));
        assert!(!partial.to_string().contains("fixture-only"));
        let mut failed = json!({"ok":false, "error":{"code":"timeout"}, "evidence":{
            "action":"close", "sessionId":"fixture-only", "cleanupPending":true,
            "processCleanupVerified":true, "workerProcessHandleRetained":true,
            "dispatched":true, "visualChangeObserved":null, "verified":false,
            "workerCleanup":{"workerTerminationAttempted":false, "workerTerminationAcknowledged":false,
                "workerTerminationPreviouslyAcknowledged":true, "workerExitObservedBeforeJobCleanup":false,
                "workerExitObserved":true, "workerIoReleased":false,
                "workerRequestThreadReleased":true, "workerStderrThreadReleased":false,
                "workerRequestThreadPanicked":false, "workerStderrThreadPanicked":null,
                "workerStderrPreview":"fixture-only"},
        }});
        let before = SessionEndpoint { foreground: Some(1), cursor: Some((2, 3)), input_tick: None };
        let after = SessionEndpoint { foreground: Some(2), ..Default::default() };
        let receipt = close_receipt(&failed, "initial", before, after);
        assert_eq!(receipt["fixtureUnwinding"], false);
        assert_eq!(receipt["errorCode"], "timeout");
        assert_eq!(receipt["workerCleanup"]["workerTerminationAttempted"], false);
        assert_eq!(receipt["workerCleanup"]["workerTerminationAcknowledged"], false);
        assert_eq!(receipt["workerCleanup"]["workerTerminationPreviouslyAcknowledged"], true);
        assert_eq!(receipt["workerCleanup"]["workerExitObservedBeforeJobCleanup"], false);
        assert_eq!(receipt["workerCleanup"]["workerRequestThreadReleased"], true);
        assert_eq!(receipt["workerCleanup"]["workerStderrThreadReleased"], false);
        assert_eq!(receipt["workerCleanup"].get("workerStderrThreadPanicked"), Some(&Value::Null));
        assert_eq!(receipt["fixtureSessionObservation"]["foregroundPreserved"], false);
        assert_eq!(receipt["fixtureSessionObservation"].get("cursorPreserved"), Some(&Value::Null));
        assert_eq!(receipt["dispatched"], true);
        assert_eq!(receipt.get("visualChangeObserved"), Some(&Value::Null));
        assert_eq!(receipt["verified"], false);
        assert!(!receipt.to_string().contains("fixture-only"));
        assert!(pending_close_retry(&failed, "fixture-only"));
        assert!(!pending_close_retry(&failed, "other"));
        let mut startup = failed.clone();
        startup["evidence"]["workerRequestSubmitted"] = json!(true);
        startup["evidence"]["pixels"] = json!("fixture-only");
        let setup = setup_receipt(&startup);
        assert_eq!(setup["errorCode"], "timeout");
        assert_eq!(setup["workerRequestSubmitted"], true);
        for key in ["requestExecutionStarted", "requestExpiredBeforeExecution", "availablePhysicalBytes", "memoryLimitMiB"] {
            assert_eq!(setup.get(key), Some(&Value::Null));
        }
        assert!(!setup.to_string().contains("fixture-only"));
        let denied = setup_receipt(&json!({"ok":false, "error":{"code":"budget_exceeded"}, "evidence":{
            "action":"create", "sessionId":"fixture-only", "requestSubmitted":true, "requestCompleted":true,
            "requestExecutionStarted":true, "requestExpiredBeforeExecution":false,
            "availablePhysicalBytes":2_684_354_559_u64, "memoryLimitMiB":512,
            "dispatched":false, "visualChangeObserved":null, "verified":false,
            "foregroundPreserved":true, "cursorPreserved":true, "backgroundSafe":true,
        }}));
        assert_eq!(denied["errorCode"], "budget_exceeded");
        assert_eq!(denied["requestExecutionStarted"], true);
        assert_eq!(denied["requestExpiredBeforeExecution"], false);
        assert_eq!(denied["availablePhysicalBytes"].as_u64(), Some(2_684_354_559));
        assert_eq!(denied["memoryLimitMiB"], 512);
        assert_eq!(denied["dispatched"], false);
        assert_eq!(denied.get("visualChangeObserved"), Some(&Value::Null));
        assert_eq!(denied["verified"], false);
        assert_eq!(denied["foregroundPreserved"], true);
        assert_eq!(denied["cursorPreserved"], true);
        assert!(!denied.to_string().contains("fixture-only"));
        let inspect = setup_receipt(&json!({"ok":true,"data":{"windows":[{"title":"fixture-only"}]}}));
        assert_eq!(inspect["windowCount"], 1);
        assert!(!inspect.to_string().contains("fixture-only"));
        let mut desktop_reports = Vec::new();
        close_fixture_desktop(|| Ok(()), |record| desktop_reports.push(record)).unwrap();
        assert_eq!(desktop_reports, [json!({
            "attempt":"initial", "fixtureUnwinding":false, "closeDesktopAttempted":true,
            "desktopHandleClosed":true, "errorHresult":null, "desktopObjectDestroyed":null,
        })]);
        for retry in [Ok(()), Err(-2)] {
            desktop_reports.clear();
            let mut outcomes = [Err(-1), retry].into_iter();
            let first = close_fixture_desktop(|| outcomes.next().unwrap(), |record| desktop_reports.push(record));
            assert_eq!(first, Err(-1));
            assert_eq!(desktop_reports.len(), 2);
            assert_eq!(desktop_reports[0]["attempt"], "initial");
            assert_eq!(desktop_reports[0]["desktopHandleClosed"], false);
            assert_eq!(desktop_reports[0]["errorHresult"], -1);
            assert_eq!(desktop_reports[1]["attempt"], "cleanup_retry");
            assert_eq!(desktop_reports[1]["desktopHandleClosed"], retry.is_ok());
            assert_eq!(desktop_reports[1]["errorHresult"], json!(retry.err()));
        }
        struct DesktopProbe<'a>(&'a RefCell<Vec<&'static str>>, &'a RefCell<Vec<Value>>);
        impl Drop for DesktopProbe<'_> {
            fn drop(&mut self) {
                self.0.borrow_mut().push("desktop");
                let _ = close_fixture_desktop(|| Err(-3), |record| self.1.borrow_mut().push(record));
            }
        }
        let events = RefCell::new(Vec::new());
        let unwind_reports = RefCell::new(Vec::new());
        let first = RefCell::new(Value::Null);
        let original = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = SessionCloseGuard(Some(|| {
                let result = close_with_retry("fixture-only", |attempt| {
                    events.borrow_mut().push(attempt);
                    if attempt == "initial" { failed.clone() } else { json!({"ok":true}) }
                });
                first.replace(close_receipt(&result, "initial", before, after));
                result
            }));
            let _desktop = DesktopProbe(&events, &unwind_reports);
            // Exercise real unwinding without invoking the process-wide panic hook.
            std::panic::resume_unwind(Box::new("original fixture failure"));
        })).unwrap_err();
        assert_eq!(original.downcast_ref::<&str>(), Some(&"original fixture failure"));
        assert_eq!(events.take(), ["desktop", "initial", "cleanup_retry"]);
        let unwind_reports = unwind_reports.take();
        assert_eq!(unwind_reports.len(), 2);
        for record in unwind_reports {
            assert_eq!(record["fixtureUnwinding"], true);
            assert_eq!(record["errorHresult"], -3);
            assert_eq!(record["desktopHandleClosed"], false);
            assert_eq!(record.get("desktopObjectDestroyed"), Some(&Value::Null));
        }
        let mut expected = receipt;
        expected["fixtureUnwinding"] = json!(true);
        assert_eq!(first.take(), expected);
        SessionCloseGuard(Some(|| {
            events.borrow_mut().push("premature close");
            json!({"ok":true})
        })).handoff();
        let explicit = SessionCloseGuard(Some(|| {
            events.borrow_mut().push("explicit");
            json!({"ok":true})
        }));
        assert_eq!(explicit.close()["ok"], true);
        assert_eq!(events.take(), ["explicit"]);
        for id in ["other", "fixture-only"] {
            let result = close_with_retry(id, |attempt| {
                events.borrow_mut().push(attempt);
                failed.clone()
            });
            assert_eq!(result, failed);
            let expected: &[&str] = if id == "other" { &["initial"] } else { &["initial", "cleanup_retry"] };
            assert_eq!(events.take(), expected);
        }
        for (field, value) in [("action", json!("capture")), ("cleanupPending", Value::Null), ("cleanupPending", json!(false))] {
            let mut rejected = failed.clone();
            rejected["evidence"][field] = value;
            assert!(!pending_close_retry(&rejected, "fixture-only"));
        }
        failed["ok"] = json!(true);
        assert!(!pending_close_retry(&failed, "fixture-only"));
        println!("owned-cleanup-receipt-fixture=synthetic-checks-passed");
    }

    fn capture_observation(parent: &Value) -> Value {
        let native = &parent["workerResult"];
        let mut capture = serde_json::Map::new();
        for key in [
            "workerNativeRoute", "workerRequestSubmitted", "workerRequestCompleted", "workerCaptureObservationStage",
            "requestSubmitted", "requestCompleted", "requestExecutionStarted", "requestExpiredBeforeExecution",
            "workerCleanup", "workerCleanupFailure", "observationStatus", "observationCompleted",
            "visualChangeObserved", "baselineReset", "dispatched", "dispatchPrimitiveAttempts",
            "dispatchPrimitiveAcknowledgements", "foregroundPreserved", "cursorPreserved", "backgroundSafe",
            "workerBackgroundSafe", "minimizedStrategy", "minimizedWakeAttempted", "minimizedWakeApplied",
            "zOrderLowered", "wakeZOrderAtBottom", "wakeZOrderAboveShell", "wakeZOrderBoundary",
            "wakeZOrderObservationScope", "wakeSettledZOrder", "wakeSettledMinimized",
            "wakeForegroundPreserved", "wakeCursorPreserved", "wakeError",
            "wakeTargetIdentityScope", "wakeTargetIdentityPhase", "wakeTargetIdentityMatched",
            "postWakeWindowIdentityVerified", "degradedReason",
            "sessionObservationReason", "wakeCapturePolicy", "wakeCaptureAdmitted", "ownedWakeDesktopChecks",
            "preDispatchWindowIdentityVerified", "postDispatchWindowIdentityVerified",
            "postDispatchWindowIdentityFailure",
        ] {
            capture.insert(key.to_string(), parent[key].clone());
        }
        for key in [
            "captureReliable", "captureAttempted", "captureProduced", "captureFrameReadbackCompleted",
            "captureOutputDelivered", "printWindowFallbackAttempted", "captureFrameDimensions",
            "captureFrameByteCount", "captureFrameByteBudget", "captureStage", "wgcError", "wgcCleanup", "wgcFrameTiming",
            "printWindowWorker", "printWindowSourceDimensions", "printWindowResampled",
            "windowMinimizedBefore", "windowMinimizedAfter", "windowStateChanged", "wokeFromMinimized",
        ] {
            capture.insert(key.to_string(), native[key].clone());
        }
        for (key, value) in [
            ("route", &parent["captureRoute"]), ("workerRoute", &parent["route"]),
            ("providerVerified", &parent["verified"]), ("workerForegroundPreserved", &native["foregroundPreserved"]),
            ("workerCursorPreserved", &native["cursorPreserved"]),
            ("workerSessionObservationReason", &native["sessionObservationReason"]),
            ("workerPreDispatchWindowIdentityVerified", &native["preDispatchWindowIdentityVerified"]),
            ("workerPostDispatchWindowIdentityVerified", &native["postDispatchWindowIdentityVerified"]),
            ("workerPostDispatchWindowIdentityFailure", &native["postDispatchWindowIdentityFailure"]),
        ] {
            capture.insert(key.to_string(), value.clone());
        }
        let mut parent_capture = serde_json::Map::new();
        for key in [
            "captureReliable", "captureAttempted", "captureProduced", "captureFrameReadbackCompleted",
            "captureOutputDelivered", "printWindowFallbackAttempted",
            "windowMinimizedBefore", "windowMinimizedAfter", "windowStateChanged",
            "wokeFromMinimized", "minimizedWakeAttempted", "minimizedWakeApplied",
        ] {
            parent_capture.insert(key.to_string(), parent[key].clone());
        }
        parent_capture.insert("route".to_string(), parent["captureRoute"].clone());
        capture.insert("parentCapture".to_string(), Value::Object(parent_capture));
        Value::Object(capture)
    }

    fn wake_capture_record(result: &Value, before: SessionEndpoint, after: SessionEndpoint) -> Value {
        let section = if result["ok"] == json!(true) { "data" } else { "evidence" };
        let error = result.get("error").map(|error| json!({
            "code":error["code"], "message":error["message"],
        }));
        json!({
            "resultOk":result["ok"], "responseSection":section, "error":error,
            "capture":capture_observation(&result[section]),
            "decodedFrame":marker_frame_observation(&result[section]),
            "fixtureSessionObservation":{
                "foregroundBefore":before.foreground, "foregroundAfter":after.foreground,
                "cursorBefore":before.cursor, "cursorAfter":after.cursor,
                "foregroundPreserved":before.foreground.zip(after.foreground).map(|(a,b)| a == b),
                "cursorPreserved":before.cursor.zip(after.cursor).map(|(a,b)| a == b),
                "lastInputTickBefore":before.input_tick, "lastInputTickAfter":after.input_tick,
                "cursorCoordinateUnits":"physical_pixels", "cursorSamplingApi":"GetPhysicalCursorPos",
                "cursorSampleDpiAwareness":"per_monitor_v2",
            },
            "verificationScope":"synthetic-owned-worker-capture-receipt-and-session-endpoints",
            "strictSessionAcceptancePerformed":false, "realApplicationAcceptancePerformed":false,
            "frameFreshnessVerified":false,
        })
    }

    fn marker_frame_observation(parent: &Value) -> Value {
        let encoded = parent["workerResult"]["pngBase64"].as_str();
        let mut observation = json!({
            "pngAvailable":encoded.is_some(), "decodeAttempted":encoded.is_some(),
            "base64DecodeCompleted":false, "pngDecodeAttempted":false, "decodeCompleted":false,
            "pngByteCount":null, "dimensions":null, "rgbaByteCount":null,
            "redPixelCount":null, "redMarkerObserved":null,
            "greenPixelCount":null, "greenMarkerObserved":null, "decodeError":null,
            "greenMarkerPolicy":{
                "minimumGreenExclusive":200, "maximumRedExclusive":80,
                "maximumBlueExclusive":80, "minimumPixelCountExclusive":32,
            },
            "verificationScope":"same-ipc-capture-original-png",
            "strictSessionAcceptancePerformed":false, "realApplicationAcceptancePerformed":false,
            "frameFreshnessVerified":false,
        });
        let Some(encoded) = encoded else { return observation; };
        let bytes = match STANDARD.decode(encoded) {
            Ok(bytes) => bytes,
            Err(error) => {
                observation["decodeError"] = json!({
                    "code":"invalid_base64", "message":error.to_string(),
                });
                return observation;
            }
        };
        observation["base64DecodeCompleted"] = json!(true);
        observation["pngByteCount"] = json!(bytes.len());
        observation["pngDecodeAttempted"] = json!(true);
        let frame = match wcm_core::providers::vision::decode_png_bytes(&bytes) {
            Ok(frame) => frame,
            Err(error) => {
                observation["decodeError"] = json!({
                    "code":error.code, "message":error.message, "diagnostics":error.payload,
                });
                return observation;
            }
        };
        let green_pixels = green_marker_pixels(&frame);
        let red_pixels = red_marker_pixels(&frame);
        observation["redPixelCount"] = json!(red_pixels);
        observation["redMarkerObserved"] = json!(red_pixels > 32);
        observation["decodeCompleted"] = json!(true);
        observation["dimensions"] = json!({"width":frame.width, "height":frame.height});
        observation["rgbaByteCount"] = json!(frame.rgba.len());
        observation["greenPixelCount"] = json!(green_pixels);
        observation["greenMarkerObserved"] = json!(green_pixels > 32);
        observation
    }

    fn capture_frame_comparison(
        before: &Value,
        before_frame: &wcm_core::providers::vision::DecodedRgba,
        after: &Value,
        after_frame: &wcm_core::providers::vision::DecodedRgba,
    ) -> Value {
        let dimensions_changed = (before_frame.width, before_frame.height)
            != (after_frame.width, after_frame.height);
        let raw_pixels_changed = before_frame.rgba != after_frame.rgba;
        let diff = (!dimensions_changed).then(|| {
            wcm_core::providers::vision::compute_frame_diff(
                &before_frame.rgba, &after_frame.rgba,
                before_frame.width, before_frame.height, 1,
            )
        });
        let before_pixels = before_frame.rgba.as_chunks::<4>().0;
        let after_pixels = after_frame.rgba.as_chunks::<4>().0;
        let alpha_changed_pixels = (!dimensions_changed).then(|| {
            before_pixels.iter().zip(after_pixels)
                .filter(|(before, after)| before[3] != after[3]).count()
        });
        let first_changed_pixel = (!dimensions_changed).then(|| {
            before_pixels.iter().zip(after_pixels)
                .enumerate().find(|(_, (before, after))| before != after)
                .map(|(index, (before, after))| json!({
                    "x":index % before_frame.width as usize,
                    "y":index / before_frame.width as usize,
                    "before":before,"after":after,
                }))
        }).flatten();
        let mut record = json!({
            "beforeHash":before["data"]["workerResult"]["frameHash"],
            "afterHash":after["data"]["workerResult"]["frameHash"],
            "beforeDecodedDimensions":{"width":before_frame.width,"height":before_frame.height},
            "afterDecodedDimensions":{"width":after_frame.width,"height":after_frame.height},
            "beforeDecodedRgbaByteCount":before_frame.rgba.len(),
            "afterDecodedRgbaByteCount":after_frame.rgba.len(),
            "dimensionsChanged":dimensions_changed,"rawPixelsChanged":raw_pixels_changed,
            "decodedFrameChanged":dimensions_changed || raw_pixels_changed,
            "reportedFrameChangeObserved":after["data"]["visualChangeObserved"],
            "rgbChannelThreshold":1,
            "changedPixels":diff.map(|diff| diff.changed_pixels),
            "changedBounds":diff.and_then(|diff| diff.changed_bounds),
            "meanAbsoluteChannelDifference":diff.map(|diff| diff.mean_abs_diff),
            "alphaChangedPixels":alpha_changed_pixels,"firstChangedPixel":first_changed_pixel,
            "beforeCapture":capture_observation(&before["data"]),"afterCapture":capture_observation(&after["data"]),
            "comparisonScope":"same-ipc-capture-original-png",
            "strictSessionAcceptancePerformed":false,"realApplicationAcceptancePerformed":false,
        });
        if dimensions_changed || raw_pixels_changed {
            let before_png = before["data"]["workerResult"]["pngBase64"].as_str();
            let after_png = after["data"]["workerResult"]["pngBase64"].as_str();
            record["originalPngFrames"] = json!({
                "retained":before_png.is_some() && after_png.is_some(),
                "beforePngBase64":before_png,"afterPngBase64":after_png,
                "observationScope":"original_ipc_pngs_used_for_this_comparison",
                "captureReplayAttempted":false,
            });
        }
        record
    }

    #[derive(Clone, Copy, Default)]
    struct FixtureFrameGeometry {
        outer: Option<wcm_core::providers::dpi::ScreenRect>,
        list_label: Option<wcm_core::providers::dpi::ScreenRect>,
        list_window: Option<wcm_core::providers::dpi::ScreenRect>,
        list_client: Option<wcm_core::providers::dpi::ScreenRect>,
        read_only_window: Option<wcm_core::providers::dpi::ScreenRect>,
        read_only_client: Option<wcm_core::providers::dpi::ScreenRect>,
        read_only_value_matches: Option<bool>,
    }

    impl FixtureFrameGeometry {
        fn regions(self) -> [(&'static str, Option<wcm_core::providers::dpi::ScreenRect>); 5] {
            [
                ("listLabel", self.list_label),
                ("listWindow", self.list_window),
                ("listClient", self.list_client),
                ("readOnlyWindow", self.read_only_window),
                ("readOnlyClient", self.read_only_client),
            ]
        }
    }

    fn dark_pixel_sample(frame: &wcm_core::providers::vision::DecodedRgba, bounds: [i64; 4]) -> Value {
        let [left, top, right, bottom] = bounds;
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (right, bottom, left, top);
        let mut count = 0;
        for y in top..bottom {
            for x in left..right {
                let offset = (y * i64::from(frame.width) + x) as usize * 4;
                if frame.rgba[offset..offset + 3].iter().all(|channel| *channel < 128) {
                    count += 1;
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
            }
        }
        let extent = (count > 0).then_some([min_x, min_y, max_x - min_x + 1, max_y - min_y + 1]);
        json!({"count":count,"boundsInFrame":extent,"rgbEachBelow":128})
    }

    fn list_pixel_sample(frame: &wcm_core::providers::vision::DecodedRgba, bounds: [i64; 4]) -> Value {
        let [left, top, right, bottom] = bounds;
        let mut white = 0;
        let mut blue = 0;
        let mut dark = 0;
        let mut blue_rows = Vec::new();
        for y in top..bottom {
            let previous = blue;
            for x in left..right {
                let index = (y * i64::from(frame.width) + x) as usize;
                let [r, g, b, _] = frame.rgba.as_chunks::<4>().0[index];
                white += u32::from(r == 255 && g == 255 && b == 255);
                dark += u32::from(r < 128 && g < 128 && b < 128);
                blue += u32::from(b > g && g > r && b - r >= 64);
            }
            if blue > previous {
                blue_rows.push([y, i64::from(blue - previous)]);
            }
        }
        json!({
            "whitePixels":white,"darkPixels":dark,"bluePixels":blue,
            "bluePixelsByFrameY":blue_rows,"selectionVerifiedByColor":false,
        })
    }

    fn fixture_region_comparison(
        before: &Value,
        before_frame: &wcm_core::providers::vision::DecodedRgba,
        before_geometry: FixtureFrameGeometry,
        after: &Value,
        after_frame: &wcm_core::providers::vision::DecodedRgba,
        after_geometry: FixtureFrameGeometry,
    ) -> Value {
        use wcm_core::providers::dpi::ScreenRect;
        let screen_bounds = |rect: Option<ScreenRect>| {
            rect.map(|rect| [i64::from(rect.left), i64::from(rect.top),
                i64::from(rect.width()), i64::from(rect.height())])
        };
        let projection_failure = if before["data"]["captureRoute"] != "print-window"
            || after["data"]["captureRoute"] != "print-window"
        {
            Some("capture_route_not_supported")
        } else if (before_frame.width, before_frame.height) != (after_frame.width, after_frame.height) {
            Some("frame_dimensions_changed")
        } else {
            match (before_geometry.outer, after_geometry.outer) {
                (Some(a), Some(b)) if a != b => Some("outer_geometry_changed"),
                (Some(a), Some(_)) if (a.width(), a.height()) != (before_frame.width, before_frame.height) => {
                    Some("outer_frame_extent_mismatch")
                }
                (Some(_), Some(_)) => None,
                _ => Some("outer_geometry_unavailable"),
            }
        };
        let mut regions = serde_json::Map::new();
        for ((name, before_region), (_, after_region)) in before_geometry.regions().into_iter()
            .zip(after_geometry.regions())
        {
            let failure = projection_failure.or(match (before_region, after_region) {
                (Some(a), Some(b)) if a != b => Some("region_geometry_changed"),
                (Some(a), Some(_)) if a.is_empty() => Some("region_empty"),
                (Some(_), Some(_)) => None,
                _ => Some("region_geometry_unavailable"),
            });
            let mut region = json!({
                "beforeScreenBounds":screen_bounds(before_region),
                "afterScreenBounds":screen_bounds(after_region),
                "projected":false,"projectionFailure":failure,"boundsInFrame":null,
                "rawChangedPixelsInside":null,"rawChangedPixelsOutside":null,
                "rgbChangedPixelsInside":null,"rgbChangedPixelsOutside":null,
                "alphaChangedPixelsInside":null,"alphaChangedPixelsOutside":null,
                "rawChangesConfinedToRegion":null,
                "firstChangedPixelInside":null,"firstChangedPixelOutside":null,
            });
            if failure.is_none() {
                let outer = before_geometry.outer.unwrap();
                let bounds = before_region.unwrap();
                let left = i64::from(bounds.left) - i64::from(outer.left);
                let top = i64::from(bounds.top) - i64::from(outer.top);
                let right = i64::from(bounds.right) - i64::from(outer.left);
                let bottom = i64::from(bounds.bottom) - i64::from(outer.top);
                if left < 0 || top < 0 || right > i64::from(before_frame.width)
                    || bottom > i64::from(before_frame.height)
                {
                    region["projectionFailure"] = json!("region_outside_frame");
                } else {
                    let mut raw = [0u64; 2];
                    let mut rgb = [0u64; 2];
                    let mut alpha = [0u64; 2];
                    let mut first = [Value::Null, Value::Null];
                    for (index, (a, b)) in before_frame.rgba.as_chunks::<4>().0.iter()
                        .zip(after_frame.rgba.as_chunks::<4>().0).enumerate()
                    {
                        let x = (index % before_frame.width as usize) as i64;
                        let y = (index / before_frame.width as usize) as i64;
                        let partition = usize::from(x < left || x >= right || y < top || y >= bottom);
                        if a != b {
                            raw[partition] += 1;
                            if first[partition].is_null() {
                                first[partition] = json!({"x":x,"y":y,"before":a,"after":b});
                            }
                        }
                        if a[..3] != b[..3] { rgb[partition] += 1; }
                        if a[3] != b[3] { alpha[partition] += 1; }
                    }
                    region["projected"] = json!(true);
                    if name == "readOnlyClient" {
                        let rect = [left, top, right, bottom];
                        region["beforeDarkPixels"] = dark_pixel_sample(before_frame, rect);
                        region["afterDarkPixels"] = dark_pixel_sample(after_frame, rect);
                    } else if name == "listClient" {
                        let rect = [left, top, right, bottom];
                        region["beforeListPixels"] = list_pixel_sample(before_frame, rect);
                        region["afterListPixels"] = list_pixel_sample(after_frame, rect);
                    }
                    region["boundsInFrame"] = json!([left, top, right - left, bottom - top]);
                    for (key, value) in [
                        ("rawChangedPixelsInside", raw[0]), ("rawChangedPixelsOutside", raw[1]),
                        ("rgbChangedPixelsInside", rgb[0]), ("rgbChangedPixelsOutside", rgb[1]),
                        ("alphaChangedPixelsInside", alpha[0]), ("alphaChangedPixelsOutside", alpha[1]),
                    ] {
                        region[key] = json!(value);
                    }
                    region["rawChangesConfinedToRegion"] = json!(raw[0] > 0 && raw[1] == 0);
                    region["firstChangedPixelInside"] = first[0].take();
                    region["firstChangedPixelOutside"] = first[1].take();
                }
            }
            regions.insert(name.to_string(), region);
        }
        json!({
            "beforeOuterScreenBounds":screen_bounds(before_geometry.outer),
            "afterOuterScreenBounds":screen_bounds(after_geometry.outer),
            "readOnlyValueMatchesAfterFirstCapture":before_geometry.read_only_value_matches,
            "readOnlyValueMatchesAfterSecondCapture":after_geometry.read_only_value_matches,
            "captureProjectionFailure":projection_failure,"regions":regions,
            "rgbChannelThreshold":1,"coordinateUnits":"physical_pixels",
            "geometryObservationScope":"adjacent-pmv2-geometry-query-snapshots",
            "comparisonScope":"same-ipc-capture-original-png-control-regions",
            "frameFreshnessVerified":false,"strictSessionAcceptancePerformed":false,
            "realApplicationAcceptancePerformed":false,
        })
    }

    pub(super) fn read_only_region_fixture() {
        use wcm_core::providers::{dpi::ScreenRect, vision::DecodedRgba};
        let result = json!({"data":{"captureRoute":"print-window","verified":false}});
        let before = DecodedRgba { width:4, height:2, rgba:[0,255,0,255].repeat(8) };
        let geometry = FixtureFrameGeometry {
            outer:Some(ScreenRect::new(-100,50,-96,52)),
            list_label:Some(ScreenRect::new(-97,50,-96,51)),
            list_window:Some(ScreenRect::new(-99,50,-97,52)),
            list_client:Some(ScreenRect::new(-99,50,-97,52)),
            read_only_window:Some(ScreenRect::new(-100,50,-99,51)),
            read_only_client:Some(ScreenRect::new(-100,50,-99,51)),
            read_only_value_matches:Some(true),
        };
        let compare = |after: &DecodedRgba, after_geometry: FixtureFrameGeometry, after_result: &Value| {
            fixture_region_comparison(&result, &before, geometry, after_result, after, after_geometry)
        };
        let unchanged = compare(&before, geometry, &result);
        assert_eq!(unchanged["regions"]["listClient"]["boundsInFrame"], json!([1,0,2,2]));
        assert_eq!(unchanged["regions"]["listClient"]["rawChangedPixelsInside"], json!(0));
        assert_eq!(unchanged["regions"]["listClient"]["rawChangedPixelsOutside"], json!(0));
        assert_eq!(unchanged["regions"]["listClient"]["rawChangesConfinedToRegion"], json!(false));

        let mut changed = DecodedRgba { width:4, height:2, rgba:before.rgba.clone() };
        changed.rgba[12] = 255;
        let label = compare(&changed, geometry, &result);
        assert_eq!(label["regions"]["listLabel"]["boundsInFrame"], json!([3,0,1,1]));
        assert_eq!(label["regions"]["listLabel"]["rgbChangedPixelsInside"], 1);
        assert_eq!(label["regions"]["listWindow"]["rgbChangedPixelsInside"], 0);
        assert_eq!(label["regions"]["listWindow"]["rgbChangedPixelsOutside"], 1);
        changed.rgba.clone_from(&before.rgba);
        changed.rgba[4..8].copy_from_slice(&[109,177,230,255]);
        changed.rgba[8..12].copy_from_slice(&[255,255,255,0]);
        changed.rgba[20..24].copy_from_slice(&[0,0,0,255]);
        changed.rgba[24..28].copy_from_slice(&[192,200,255,255]);
        let list = compare(&changed, geometry, &result);
        let list_client = &list["regions"]["listClient"];
        assert_eq!(list_client["beforeListPixels"]["bluePixels"], 0);
        assert_eq!(list_client["afterListPixels"], json!({
            "whitePixels":1,"darkPixels":1,"bluePixels":1,
            "bluePixelsByFrameY":[[0,1]],"selectionVerifiedByColor":false,
        }));
        changed.rgba.clone_from(&before.rgba);
        changed.rgba[..4].copy_from_slice(&[127, 0, 0, 255]);
        let dark = compare(&changed, FixtureFrameGeometry { read_only_value_matches:Some(false), ..geometry }, &result);
        let client = &dark["regions"]["readOnlyClient"];
        assert_eq!(client["beforeDarkPixels"]["count"], 0);
        assert_eq!(client["beforeDarkPixels"]["boundsInFrame"], Value::Null);
        assert_eq!(client["afterDarkPixels"]["count"], 1);
        assert_eq!(client["afterDarkPixels"]["boundsInFrame"], json!([0,0,1,1]));
        assert_eq!(dark["readOnlyValueMatchesAfterFirstCapture"], true);
        assert_eq!(dark["readOnlyValueMatchesAfterSecondCapture"], false);
        changed.rgba.clone_from(&before.rgba);
        changed.rgba[24] = 255;
        let inside = compare(&changed, geometry, &result);
        assert_eq!(inside["regions"]["listClient"]["rawChangedPixelsInside"], json!(1));
        assert_eq!(inside["regions"]["listClient"]["rawChangedPixelsOutside"], json!(0));
        assert_eq!(inside["regions"]["listClient"]["rawChangesConfinedToRegion"], json!(true));
        assert_eq!(inside["regions"]["listClient"]["firstChangedPixelInside"]["x"], json!(2));
        assert_eq!(inside["regions"]["listClient"]["firstChangedPixelInside"]["y"], json!(1));
        assert_eq!(inside["regions"]["readOnlyClient"]["rawChangedPixelsInside"], json!(0));
        assert_eq!(inside["regions"]["readOnlyClient"]["rawChangedPixelsOutside"], json!(1));

        changed.rgba.clone_from(&before.rgba);
        changed.rgba[16] = 255;
        let outside = compare(&changed, geometry, &result);
        assert_eq!(outside["regions"]["listClient"]["rawChangedPixelsInside"], json!(0));
        assert_eq!(outside["regions"]["listClient"]["rawChangedPixelsOutside"], json!(1));
        assert_eq!(outside["regions"]["listClient"]["firstChangedPixelOutside"]["x"], json!(0));
        assert_eq!(outside["regions"]["listClient"]["firstChangedPixelOutside"]["y"], json!(1));
        assert_eq!(outside["regions"]["listClient"]["rawChangesConfinedToRegion"], json!(false));

        changed.rgba.clone_from(&before.rgba);
        changed.rgba[27] = 127;
        let alpha = compare(&changed, geometry, &result);
        assert_eq!(alpha["regions"]["listClient"]["rawChangedPixelsInside"], json!(1));
        assert_eq!(alpha["regions"]["listClient"]["rgbChangedPixelsInside"], json!(0));
        assert_eq!(alpha["regions"]["listClient"]["alphaChangedPixelsInside"], json!(1));
        assert_eq!(alpha["regions"]["listClient"]["rawChangesConfinedToRegion"], json!(true));

        for (field, changed_bounds, reason) in [
            ("listClient", Some(ScreenRect::new(-100,50,-98,52)), "region_geometry_changed"),
            ("listClient", None, "region_geometry_unavailable"),
            ("listClient", Some(ScreenRect::new(-100,50,-100,52)), "region_empty"),
            ("listClient", Some(ScreenRect::new(-101,50,-97,52)), "region_outside_frame"),
        ] {
            let mutated = FixtureFrameGeometry { list_client:changed_bounds, ..geometry };
            let comparison = fixture_region_comparison(
                &result, &before, mutated, &result, &before, mutated,
            );
            let comparison = if reason == "region_geometry_changed" {
                compare(&before, mutated, &result)
            } else { comparison };
            assert_eq!(comparison["regions"][field]["projected"], json!(false));
            assert_eq!(comparison["regions"][field]["projectionFailure"], json!(reason));
            assert_eq!(comparison["regions"][field]["rawChangedPixelsInside"], Value::Null);
            assert_eq!(comparison["regions"]["readOnlyClient"]["projected"], json!(true));
        }
        for (outer, reason) in [
            (None, "outer_geometry_unavailable"),
            (Some(ScreenRect::new(-100,50,-95,52)), "outer_frame_extent_mismatch"),
        ] {
            let mutated = FixtureFrameGeometry { outer, ..geometry };
            let comparison = fixture_region_comparison(
                &result, &before, mutated, &result, &before, mutated,
            );
            assert_eq!(comparison["captureProjectionFailure"], json!(reason));
            assert_eq!(comparison["regions"]["listClient"]["rawChangedPixelsOutside"], Value::Null);
        }
        let unsupported = compare(&before, geometry, &json!({"data":{"captureRoute":"wgc"}}));
        assert_eq!(unsupported["captureProjectionFailure"], json!("capture_route_not_supported"));
        assert_eq!(unsupported["regions"]["listClient"]["projected"], json!(false));
        let resized = DecodedRgba { width:2, height:4, rgba:before.rgba.clone() };
        let resized_comparison = compare(&resized, geometry, &result);
        assert_eq!(resized_comparison["captureProjectionFailure"], json!("frame_dimensions_changed"));
        let moved = compare(
            &before, FixtureFrameGeometry { outer:Some(ScreenRect::new(-99,50,-95,52)), ..geometry }, &result,
        );
        assert_eq!(moved["captureProjectionFailure"], json!("outer_geometry_changed"));
        assert_eq!(moved["strictSessionAcceptancePerformed"], json!(false));
        assert_eq!(moved["realApplicationAcceptancePerformed"], json!(false));
        assert_eq!(moved["frameFreshnessVerified"], json!(false));
        println!("owned-read-only-region-fixture={}", json!({
            "ok":true,"caseCount":16,"comparisonScope":"controlled-original-rgba-control-regions",
            "nativeCapturePerformed":false,"strictSessionAcceptancePerformed":false,
            "realApplicationAcceptancePerformed":false,"frameFreshnessVerified":false,
        }));
    }

    pub(super) fn frame_comparison_fixture() {
        use wcm_core::providers::vision::DecodedRgba;
        let result = json!({"data":{
            "captureRoute":"synthetic","visualChangeObserved":false,
            "observationStatus":"no_change_observed","verified":false,
            "backgroundSafe":false,"workerBackgroundSafe":false,
            "workerResult":{"frameHash":"unchanged-synthetic-hash","captureReliable":true,
                "printWindowSourceDimensions":{"width":1,"height":1},"printWindowResampled":true,
                "printWindowWorker":{"workerObservationScope":"current_request",
                    "workerRequestSubmitted":true,"workerExitObserved":true,"resourceReleaseVerified":false},
                "sessionObservationReason":"synthetic-unavailable"}
        }});
        let before = DecodedRgba {
            width: 2, height: 1, rgba: vec![0, 255, 0, 255, 0, 255, 0, 255],
        };
        let unchanged = capture_frame_comparison(&result, &before, &result, &before);
        assert_eq!(unchanged["decodedFrameChanged"], json!(false));
        assert_eq!(unchanged["changedPixels"], json!(0));
        assert_eq!(unchanged["alphaChangedPixels"], json!(0));
        assert_eq!(unchanged["firstChangedPixel"], Value::Null);
        assert!(unchanged.get("originalPngFrames").is_none());
        assert_eq!(unchanged["beforeCapture"]["workerForegroundPreserved"], Value::Null);
        assert_eq!(unchanged["beforeCapture"]["workerBackgroundSafe"], json!(false));
        assert_eq!(unchanged["afterCapture"]["providerVerified"], json!(false));
        assert_eq!(unchanged["beforeCapture"]["printWindowSourceDimensions"], json!({"width":1,"height":1}));
        assert_eq!(unchanged["afterCapture"]["printWindowResampled"], true);
        assert_eq!(
            unchanged["afterCapture"]["printWindowWorker"],
            result["data"]["workerResult"]["printWindowWorker"],
        );
        assert_eq!(unchanged["strictSessionAcceptancePerformed"], json!(false));
        let endpoint = SessionEndpoint {
            foreground: Some(1), cursor: Some((-100, 20)), input_tick: Some(7),
        };
        let changed_endpoint = SessionEndpoint { cursor: Some((-100, 19)), ..endpoint };
        let stage = session_stage_observation("capture_only_preflight", 12, endpoint, changed_endpoint);
        assert_eq!(stage["cursorPreserved"], json!(false));
        assert_eq!(stage["foregroundPreserved"], json!(true));
        assert_eq!(stage["lastInputTickChanged"], json!(false));
        assert_eq!(stage["causeEstablished"], json!(false));
        assert_eq!(stage["strictSessionAcceptancePerformed"], json!(false));
        let unknown_stage = session_stage_observation("unavailable", 13, endpoint, SessionEndpoint::default());
        for key in ["cursorPreserved", "foregroundPreserved", "lastInputTickChanged"] {
            assert_eq!(unknown_stage[key], Value::Null, "{key}");
        }

        let rgb = DecodedRgba {
            width: 2, height: 1, rgba: vec![0, 255, 0, 255, 255, 0, 0, 255],
        };
        let rgb_change = capture_frame_comparison(&result, &before, &result, &rgb);
        assert_eq!(rgb_change["decodedFrameChanged"], json!(true));
        assert_eq!(rgb_change["changedPixels"], json!(1));
        assert_eq!(rgb_change["alphaChangedPixels"], json!(0));
        assert_eq!(rgb_change["firstChangedPixel"]["x"], json!(1));
        assert_eq!(rgb_change["firstChangedPixel"]["y"], json!(0));
        assert_eq!(rgb_change["reportedFrameChangeObserved"], json!(false));
        assert_eq!(rgb_change["beforeHash"], rgb_change["afterHash"]);
        assert_eq!(rgb_change["originalPngFrames"]["retained"], false);

        let encode = |frame: &DecodedRgba| {
            let mut bytes = Vec::new();
            {
                let mut encoder = png::Encoder::new(&mut bytes, frame.width, frame.height);
                encoder.set_color(png::ColorType::Rgba);
                encoder.set_depth(png::BitDepth::Eight);
                encoder.write_header().unwrap().write_image_data(&frame.rgba).unwrap();
            }
            STANDARD.encode(bytes)
        };
        let mut before_result = result.clone();
        let mut after_result = result.clone();
        before_result["data"]["workerResult"]["pngBase64"] = json!(encode(&before));
        after_result["data"]["workerResult"]["pngBase64"] = json!(encode(&rgb));
        let retained = capture_frame_comparison(&before_result, &before, &after_result, &rgb);
        assert_eq!(retained["originalPngFrames"]["retained"], true);
        for (key, expected) in [("beforePngBase64", &before), ("afterPngBase64", &rgb)] {
            let bytes = STANDARD.decode(retained["originalPngFrames"][key].as_str().unwrap()).unwrap();
            let decoded = wcm_core::providers::vision::decode_png_bytes(&bytes).unwrap();
            assert_eq!((decoded.width, decoded.height), (expected.width, expected.height));
            assert_eq!(decoded.rgba, expected.rgba);
        }
        assert_eq!(retained["afterCapture"]["providerVerified"], false);

        let alpha = DecodedRgba {
            width: 2, height: 1, rgba: vec![0, 255, 0, 127, 0, 255, 0, 255],
        };
        let alpha_change = capture_frame_comparison(&result, &before, &result, &alpha);
        assert_eq!(alpha_change["decodedFrameChanged"], json!(true));
        assert_eq!(alpha_change["changedPixels"], json!(0));
        assert_eq!(alpha_change["alphaChangedPixels"], json!(1));
        assert_eq!(alpha_change["firstChangedPixel"]["x"], json!(0));

        let resized = DecodedRgba { width: 1, height: 2, rgba: before.rgba.clone() };
        let size_change = capture_frame_comparison(&result, &before, &result, &resized);
        assert_eq!(size_change["dimensionsChanged"], json!(true));
        assert_eq!(size_change["rawPixelsChanged"], json!(false));
        assert_eq!(size_change["decodedFrameChanged"], json!(true));
        assert_eq!(size_change["changedPixels"], Value::Null);
        assert_eq!(size_change["alphaChangedPixels"], Value::Null);
        assert_eq!(size_change["firstChangedPixel"], Value::Null);
        println!("owned-frame-comparison-fixture={}", json!({
            "ok":true,"caseCount":5,"originalPngRetentionVerified":true,
            "comparisonScope":"synthetic-decoded-frames",
            "nativeCapturePerformed":false,"realApplicationAcceptancePerformed":false,
            "strictSessionAcceptancePerformed":false,
        }));
    }

    pub(super) fn wake_receipt_fixture() {
        let before = SessionEndpoint { foreground: Some(7), cursor: Some((-100,20)), input_tick: Some(9) };
        let after = SessionEndpoint { foreground: Some(7), cursor: Some((-99,20)), input_tick: Some(10) };
        let mut success = json!({"ok":true, "data":{
            "route":"win32-owned-desktop-worker", "captureRoute":"print-window", "workerNativeRoute":"print-window",
            "workerRequestSubmitted":true, "workerRequestCompleted":true, "workerCaptureObservationStage":"reply_received",
            "captureAttempted":true, "captureProduced":true, "captureReliable":true,
            "dispatched":false, "dispatchPrimitiveAttempts":0, "dispatchPrimitiveAcknowledgements":0, "verified":false,
            "backgroundSafe":false, "cursorPreserved":true, "workerBackgroundSafe":false,
            "minimizedWakeApplied":true, "windowStateChanged":true, "wakeZOrderAtBottom":false,
            "wakeZOrderAboveShell":true, "wakeZOrderBoundary":"immediate_shell_predecessor",
            "workerResult":{"route":"print-window", "captureAttempted":true, "captureProduced":true,
                "captureReliable":true, "captureFrameDimensions":{"width":3,"height":2}, "captureFrameByteCount":24,
                "windowStateChanged":true, "foregroundPreserved":null, "cursorPreserved":null,
                "pngBase64":"should-not-leak", "applicationTitle":"should-not-leak", "verified":true},
        }, "evidence":{"captureRoute":"wrong-section"}});
        success["data"]["wakeCapturePolicy"] = json!("owned_non_input_desktop");
        success["data"]["wakeCaptureAdmitted"] = json!(true);
        success["data"]["wakeCursorPreserved"] = json!(true);
        success["data"]["wakeTargetIdentityScope"] = json!("thread_process");
        success["data"]["wakeTargetIdentityPhase"] = json!("readback");
        success["data"]["wakeTargetIdentityMatched"] = json!(true);
        success["data"]["postWakeWindowIdentityVerified"] = json!(true);
        for key in ["preDispatchWindowIdentityVerified", "postDispatchWindowIdentityVerified"] {
            success["data"][key] = json!(true);
            success["data"]["workerResult"][key] = json!(true);
        }
        success["data"]["ownedWakeDesktopChecks"] = json!({
            "beforeWake":{"checkPassed":true}, "beforeCapture":{"checkPassed":true},
            "afterOperation":{"checkPassed":true},
        });
        let record = wake_capture_record(&success, before, after);
        assert_eq!(record["responseSection"], json!("data"));
        assert_eq!(record["capture"]["route"], json!("print-window"));
        assert_eq!(record["capture"]["workerCaptureObservationStage"], json!("reply_received"));
        assert_eq!(record["capture"]["providerVerified"], json!(false));
        assert_eq!(record["capture"]["cursorPreserved"], json!(true));
        assert_eq!(record["fixtureSessionObservation"]["cursorPreserved"], json!(false));
        assert_eq!(record["fixtureSessionObservation"]["cursorBefore"], json!([-100,20]));
        assert_eq!(record["capture"]["workerCursorPreserved"], Value::Null);
        assert_eq!(record["capture"]["preDispatchWindowIdentityVerified"], json!(true));
        assert_eq!(record["capture"]["postDispatchWindowIdentityVerified"], json!(true));
        assert_eq!(record["capture"]["workerPreDispatchWindowIdentityVerified"], json!(true));
        assert_eq!(record["capture"]["workerPostDispatchWindowIdentityVerified"], json!(true));
        assert_eq!(record["capture"]["postDispatchWindowIdentityFailure"], Value::Null);
        assert_eq!(record["capture"]["workerPostDispatchWindowIdentityFailure"], Value::Null);
        for key in [
            "wakeCapturePolicy", "wakeCaptureAdmitted", "ownedWakeDesktopChecks", "wakeCursorPreserved",
            "wakeTargetIdentityScope", "wakeTargetIdentityPhase", "wakeTargetIdentityMatched",
            "postWakeWindowIdentityVerified",
        ] {
            assert_eq!(record["capture"][key], success["data"][key], "{key}");
        }
        assert!(!record.to_string().contains("should-not-leak"));
        assert_eq!(record["strictSessionAcceptancePerformed"], json!(false));
        assert_eq!(record["realApplicationAcceptancePerformed"], json!(false));
        assert_eq!(record["frameFreshnessVerified"], json!(false));

        let failed = json!({"ok":false,"error":{"code":"provider_unavailable","message":"original wake failure"},
            "data":{"captureRoute":"wrong-section"},
            "evidence":{"captureRoute":"none", "workerRequestCompleted":true,
                "workerCaptureObservationStage":"reply_received", "captureAttempted":false, "captureProduced":false,
                "captureReliable":false, "windowStateChanged":true, "minimizedWakeApplied":true,
                "cursorPreserved":false, "wakeCursorPreserved":false, "backgroundSafe":false, "verified":false,
                "wakeTargetIdentityPhase":"readback", "wakeTargetIdentityMatched":true,
                "postWakeWindowIdentityVerified":null,
                "wakeZOrderBoundary":"unconfirmed", "wakeError":"original placement failure",
                "workerResult":{"captureAttempted":false,"captureProduced":false,"captureReliable":false,
                    "windowStateChanged":true,"cursorPreserved":null}}
        });
        let record = wake_capture_record(&failed, before, before);
        assert_eq!(record["responseSection"], json!("evidence"));
        assert_eq!(record["error"]["message"], json!("original wake failure"));
        assert_eq!(record["capture"]["route"], json!("none"));
        assert_eq!(record["capture"]["workerRequestCompleted"], json!(true));
        assert_eq!(record["capture"]["parentCapture"]["captureAttempted"], json!(false));
        assert_eq!(record["capture"]["windowStateChanged"], json!(true));
        assert_eq!(record["capture"]["wakeError"], json!("original placement failure"));
        assert_eq!(record["capture"]["cursorPreserved"], json!(false));
        assert_eq!(record["capture"]["wakeCursorPreserved"], json!(false));
        assert_eq!(record["capture"]["wakeTargetIdentityMatched"], json!(true));
        assert_eq!(record["capture"].get("postWakeWindowIdentityVerified"), Some(&Value::Null));
        assert_eq!(record["fixtureSessionObservation"]["cursorPreserved"], json!(true));

        let transport = json!({"ok":false, "error":{"code":"timeout","message":"original missing reply"},
            "evidence":{"workerRequestSubmitted":null,"workerRequestCompleted":false,
                "workerCaptureObservationStage":"request_submission_unknown","captureAttempted":null,
                "captureProduced":null,"captureReliable":false,"windowStateChanged":true,"minimizedWakeApplied":true,
                "workerCleanup":{"workerIoReleased":false},"workerCleanupFailure":{"errorCode":"timeout"},
                "verified":false}
        });
        let record = wake_capture_record(&transport, SessionEndpoint::default(), SessionEndpoint::default());
        assert_eq!(record["capture"]["workerRequestSubmitted"], Value::Null);
        assert_eq!(record["capture"]["workerRequestCompleted"], json!(false));
        assert_eq!(record["capture"]["captureAttempted"], Value::Null);
        assert_eq!(record["capture"]["parentCapture"]["captureAttempted"], Value::Null);
        assert_eq!(record["capture"]["windowStateChanged"], Value::Null);
        assert_eq!(record["capture"]["parentCapture"]["windowStateChanged"], json!(true));
        assert_eq!(record["capture"]["workerCleanup"]["workerIoReleased"], json!(false));
        assert_eq!(record["capture"]["preDispatchWindowIdentityVerified"], Value::Null);
        assert_eq!(record["capture"]["postDispatchWindowIdentityVerified"], Value::Null);
        assert_eq!(record["capture"]["workerPreDispatchWindowIdentityVerified"], Value::Null);
        assert_eq!(record["capture"]["workerPostDispatchWindowIdentityVerified"], Value::Null);
        assert_eq!(record["fixtureSessionObservation"]["cursorPreserved"], Value::Null);
        assert_eq!(record["fixtureSessionObservation"]["foregroundPreserved"], Value::Null);
        assert_eq!(record["fixtureSessionObservation"]["lastInputTickBefore"], Value::Null);
        assert_eq!(record["error"]["message"], json!("original missing reply"));
        for key in ["wakeCursorPreserved", "wakeTargetIdentityScope", "wakeTargetIdentityPhase",
            "wakeTargetIdentityMatched", "postWakeWindowIdentityVerified"] {
            assert_eq!(record["capture"].get(key), Some(&Value::Null), "{key}");
        }

        let mut pre_identity = json!({"ok":false,
            "error":{"code":"stale_target","message":"original pre-executor identity rejection"},
            "data":{"captureRoute":"wrong-section"},
            "evidence":{"route":"win32-owned-desktop-worker","captureRoute":"none",
                "workerRequestSubmitted":true,"workerRequestCompleted":true,
                "workerCaptureObservationStage":"reply_received",
                "preDispatchWindowIdentityVerified":false,"verified":false,"backgroundSafe":false,
                "dispatched":false,"dispatchPrimitiveAttempts":0,"dispatchPrimitiveAcknowledgements":0,
                "workerResult":{"captureRoute":"none","preDispatchWindowIdentityVerified":false}}
        });
        for key in [
            "captureAttempted", "captureProduced", "captureFrameReadbackCompleted",
            "captureOutputDelivered", "printWindowFallbackAttempted", "captureReliable",
        ] {
            pre_identity["evidence"][key] = json!(false);
            pre_identity["evidence"]["workerResult"][key] = json!(false);
        }
        let record = wake_capture_record(&pre_identity, before, before);
        assert_eq!(record["responseSection"], json!("evidence"));
        assert_eq!(record["error"]["code"], json!("stale_target"));
        assert_eq!(record["error"]["message"], json!("original pre-executor identity rejection"));
        assert_eq!(record["capture"]["route"], json!("none"));
        assert_eq!(record["capture"]["providerVerified"], json!(false));
        assert_eq!(record["capture"]["workerRequestSubmitted"], json!(true));
        assert_eq!(record["capture"]["workerRequestCompleted"], json!(true));
        assert_eq!(record["capture"]["workerCaptureObservationStage"], json!("reply_received"));
        assert_eq!(record["capture"]["preDispatchWindowIdentityVerified"], json!(false));
        assert_eq!(record["capture"]["workerPreDispatchWindowIdentityVerified"], json!(false));
        for key in [
            "captureAttempted", "captureProduced", "captureFrameReadbackCompleted",
            "captureOutputDelivered", "printWindowFallbackAttempted", "captureReliable",
        ] {
            assert_eq!(record["capture"][key], json!(false), "{key}");
            assert_eq!(record["capture"]["parentCapture"][key], json!(false), "{key}");
        }
        for key in [
            "postDispatchWindowIdentityVerified", "postDispatchWindowIdentityFailure",
            "workerPostDispatchWindowIdentityVerified", "workerPostDispatchWindowIdentityFailure",
            "minimizedWakeAttempted", "minimizedWakeApplied", "windowStateChanged",
            "windowMinimizedBefore", "windowMinimizedAfter", "workerForegroundPreserved",
            "workerCursorPreserved",
        ] {
            assert_eq!(record["capture"][key], Value::Null, "{key}");
        }
        assert_eq!(record["decodedFrame"]["pngAvailable"], json!(false));
        assert_eq!(record["decodedFrame"]["decodeAttempted"], json!(false));
        assert_eq!(record["decodedFrame"]["greenMarkerObserved"], Value::Null);
        for key in [
            "strictSessionAcceptancePerformed", "realApplicationAcceptancePerformed",
            "frameFreshnessVerified",
        ] {
            assert_eq!(record[key], json!(false), "{key}");
        }
        assert!(!record.to_string().contains("wrong-section"));
        let mut missing_target = pre_identity.clone();
        missing_target["error"] = json!({
            "code":"validation_failed","message":"Native worker requires an owned window identity.",
        });
        missing_target["evidence"].as_object_mut().unwrap()
            .remove("preDispatchWindowIdentityVerified");
        missing_target["evidence"]["workerResult"].as_object_mut().unwrap()
            .remove("preDispatchWindowIdentityVerified");
        let record = wake_capture_record(&missing_target, before, before);
        assert_eq!(record["responseSection"], json!("evidence"));
        assert_eq!(record["error"]["code"], json!("validation_failed"));
        assert_eq!(record["error"]["message"], json!("Native worker requires an owned window identity."));
        assert_eq!(record["capture"]["workerRequestSubmitted"], json!(true));
        assert_eq!(record["capture"]["workerRequestCompleted"], json!(true));
        assert_eq!(record["capture"]["workerCaptureObservationStage"], json!("reply_received"));
        assert_eq!(record["capture"]["route"], json!("none"));
        assert_eq!(record["capture"]["providerVerified"], json!(false));
        for key in [
            "captureAttempted", "captureProduced", "captureFrameReadbackCompleted",
            "captureOutputDelivered", "printWindowFallbackAttempted", "captureReliable",
        ] {
            assert_eq!(record["capture"][key], json!(false), "{key}");
            assert_eq!(record["capture"]["parentCapture"][key], json!(false), "{key}");
        }
        for key in [
            "preDispatchWindowIdentityVerified", "postDispatchWindowIdentityVerified",
            "workerPreDispatchWindowIdentityVerified", "workerPostDispatchWindowIdentityVerified",
            "postDispatchWindowIdentityFailure", "workerPostDispatchWindowIdentityFailure",
            "baselineReset", "observationCompleted", "observationStatus", "visualChangeObserved",
            "minimizedWakeAttempted", "minimizedWakeApplied", "windowStateChanged",
            "windowMinimizedBefore", "windowMinimizedAfter",
        ] {
            assert_eq!(record["capture"][key], Value::Null, "{key}");
        }
        assert_eq!(record["decodedFrame"]["pngAvailable"], json!(false));
        assert_eq!(record["decodedFrame"]["decodeAttempted"], json!(false));
        assert_eq!(record["decodedFrame"]["greenMarkerObserved"], Value::Null);
        for key in [
            "strictSessionAcceptancePerformed", "realApplicationAcceptancePerformed",
            "frameFreshnessVerified",
        ] {
            assert_eq!(record[key], json!(false), "{key}");
        }
        println!("owned-wake-receipt-fixture={}", json!({
            "ok":true,"caseCount":5,"comparisonScope":"synthetic-worker-capture-receipts",
            "nativeCapturePerformed":false,"strictSessionAcceptancePerformed":false,
            "realApplicationAcceptancePerformed":false,"frameFreshnessVerified":false,
        }));
    }

    pub(super) fn wake_frame_fixture() {
        let make_png = |green_pixels: usize| {
            let mut rgba = [255, 0, 0, 255].repeat(64);
            for pixel in rgba.as_chunks_mut::<4>().0.iter_mut().take(green_pixels) {
                *pixel = [0, 255, 0, 255];
            }
            let mut bytes = Vec::new();
            {
                let mut encoder = png::Encoder::new(&mut bytes, 8, 8);
                encoder.set_color(png::ColorType::Rgba);
                encoder.set_depth(png::BitDepth::Eight);
                let mut writer = encoder.write_header().unwrap();
                writer.write_image_data(&rgba).unwrap();
                writer.finish().unwrap();
            }
            bytes
        };
        let result_with_png = |encoded: &str| json!({"ok":true, "data":{
            "captureRoute":"print-window", "verified":false, "workerResult":{
                "captureReliable":true, "pngBase64":encoded, "applicationTitle":"should-not-leak",
            },
        }});
        let record = |result: &Value| wake_capture_record(
            result, SessionEndpoint::default(), SessionEndpoint::default(),
        );
        for (green_pixels, marker_observed) in [(64, true), (0, false), (32, false), (33, true)] {
            let bytes = make_png(green_pixels);
            let encoded = STANDARD.encode(&bytes);
            let observed = record(&result_with_png(&encoded));
            let frame = &observed["decodedFrame"];
            assert_eq!(frame["decodeAttempted"], json!(true));
            assert_eq!(frame["base64DecodeCompleted"], json!(true));
            assert_eq!(frame["pngDecodeAttempted"], json!(true));
            assert_eq!(frame["decodeCompleted"], json!(true));
            assert_eq!(frame["pngByteCount"], json!(bytes.len()));
            assert_eq!(frame["dimensions"], json!({"width":8,"height":8}));
            assert_eq!(frame["rgbaByteCount"], json!(256));
            assert_eq!(frame["greenPixelCount"], json!(green_pixels));
            assert_eq!(frame["greenMarkerObserved"], json!(marker_observed));
            assert_eq!(frame["decodeError"], Value::Null);
            for flag in [
                "strictSessionAcceptancePerformed", "realApplicationAcceptancePerformed",
                "frameFreshnessVerified",
            ] {
                assert_eq!(frame[flag], json!(false), "{flag}");
                assert_eq!(observed[flag], json!(false), "{flag}");
            }
            assert_eq!(observed["capture"]["providerVerified"], json!(false));
            assert!(!observed.to_string().contains(&encoded));
            assert!(!observed.to_string().contains("should-not-leak"));
        }

        let missing = record(&json!({"ok":true,"data":{"workerResult":{},"verified":false}}));
        assert_eq!(missing["decodedFrame"]["pngAvailable"], json!(false));
        assert_eq!(missing["decodedFrame"]["decodeAttempted"], json!(false));
        assert_eq!(missing["decodedFrame"]["decodeCompleted"], json!(false));
        assert_eq!(missing["decodedFrame"]["greenMarkerObserved"], Value::Null);
        assert_eq!(missing["decodedFrame"]["greenPixelCount"], Value::Null);
        assert_eq!(missing["decodedFrame"]["pngByteCount"], Value::Null);
        assert_eq!(missing["decodedFrame"]["decodeError"], Value::Null);

        let invalid = record(&result_with_png("should-not-leak"));
        assert_eq!(invalid["decodedFrame"]["decodeAttempted"], json!(true));
        assert_eq!(invalid["decodedFrame"]["base64DecodeCompleted"], json!(false));
        assert_eq!(invalid["decodedFrame"]["pngDecodeAttempted"], json!(false));
        assert_eq!(invalid["decodedFrame"]["decodeCompleted"], json!(false));
        assert_eq!(invalid["decodedFrame"]["greenMarkerObserved"], Value::Null);
        assert_eq!(invalid["decodedFrame"]["greenPixelCount"], Value::Null);
        assert_eq!(invalid["decodedFrame"]["decodeError"]["code"], json!("invalid_base64"));
        assert!(!invalid.to_string().contains("should-not-leak"));

        let non_png_bytes = b"controlled non-PNG";
        let non_png = record(&result_with_png(&STANDARD.encode(non_png_bytes)));
        let expected_error = wcm_core::providers::vision::decode_png_bytes(non_png_bytes).unwrap_err();
        assert_eq!(non_png["decodedFrame"]["base64DecodeCompleted"], json!(true));
        assert_eq!(non_png["decodedFrame"]["pngDecodeAttempted"], json!(true));
        assert_eq!(non_png["decodedFrame"]["decodeCompleted"], json!(false));
        assert_eq!(non_png["decodedFrame"]["pngByteCount"], json!(non_png_bytes.len()));
        assert_eq!(non_png["decodedFrame"]["greenMarkerObserved"], Value::Null);
        assert_eq!(non_png["decodedFrame"]["greenPixelCount"], Value::Null);
        assert_eq!(non_png["decodedFrame"]["decodeError"]["code"], json!(expected_error.code));
        assert_eq!(non_png["decodedFrame"]["decodeError"]["message"], json!(expected_error.message));
        assert_eq!(non_png["decodedFrame"]["decodeError"]["diagnostics"], json!(expected_error.payload));

        let failed = record(&json!({
            "ok":false, "error":{"code":"provider_unavailable","message":"original late failure"},
            "data":{"workerResult":{"pngBase64":"wrong-section"}},
            "evidence":{"captureRoute":"print-window","verified":false,"workerResult":{
                "pngBase64":STANDARD.encode(make_png(64)), "captureReliable":false,
                "captureProduced":true,"captureFrameReadbackCompleted":true,"captureOutputDelivered":false,
            }},
        }));
        assert_eq!(failed["responseSection"], json!("evidence"));
        assert_eq!(failed["error"]["code"], json!("provider_unavailable"));
        assert_eq!(failed["error"]["message"], json!("original late failure"));
        assert_eq!(failed["decodedFrame"]["decodeCompleted"], json!(true));
        assert_eq!(failed["decodedFrame"]["greenPixelCount"], json!(64));
        assert_eq!(failed["decodedFrame"]["greenMarkerObserved"], json!(true));
        assert_eq!(failed["capture"]["captureReliable"], json!(false));
        assert_eq!(failed["capture"]["captureOutputDelivered"], json!(false));
        assert_eq!(failed["capture"]["providerVerified"], json!(false));
        assert!(!failed.to_string().contains("wrong-section"));
        println!("owned-wake-frame-fixture={}", json!({
            "ok":true,"caseCount":8,"comparisonScope":"synthetic-original-wake-png",
            "nativeCapturePerformed":false,"strictSessionAcceptancePerformed":false,
            "realApplicationAcceptancePerformed":false,"frameFreshnessVerified":false,
        }));
    }

    // A successful CloseDesktop acknowledges this controller's handle only.
    fn close_fixture_desktop(
        mut close: impl FnMut() -> Result<(), i32>,
        mut report: impl FnMut(Value),
    ) -> Result<(), i32> {
        let mut attempt = |name: &str| {
            let result = close();
            report(json!({
                "attempt":name, "fixtureUnwinding":thread::panicking(),
                "closeDesktopAttempted":true, "desktopHandleClosed":result.is_ok(),
                "errorHresult":result.err(), "desktopObjectDestroyed":null,
            }));
            result
        };
        let first = attempt("initial");
        if first.is_err() {
            let _ = attempt("cleanup_retry");
        }
        first
    }

    struct FixtureDesktop(HDESK);

    impl FixtureDesktop {
        fn open(name: &str) -> Self {
            let name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
            let desktop = Self(
                unsafe {
                    OpenDesktopW(
                        PCWSTR(name.as_ptr()),
                        DESKTOP_CONTROL_FLAGS(0),
                        false,
                        DESKTOP_ENUMERATE.0 | DESKTOP_READOBJECTS.0 | DESKTOP_WRITEOBJECTS.0,
                    )
                }
                .unwrap(),
            );
            let mut input = BOOL(0);
            unsafe {
                GetUserObjectInformationW(
                    windows::Win32::Foundation::HANDLE(desktop.0.0),
                    UOI_IO,
                    Some((&mut input as *mut BOOL).cast()),
                    std::mem::size_of::<BOOL>() as u32,
                    None,
                )
            }
            .unwrap();
            assert!(
                !input.as_bool(),
                "Fixture control must remain on its owned non-input desktop."
            );
            desktop
        }

        fn window(&self, expected_pid: u32, expected_hash: &str) -> HWND {
            struct Lookup<'a> {
                expected_pid: u32,
                expected_hash: &'a str,
                window: Option<HWND>,
            }
            unsafe extern "system" fn enumerate(hwnd: HWND, context: LPARAM) -> BOOL {
                let lookup = unsafe { &mut *(context.0 as *mut Lookup<'_>) };
                let mut pid = 0;
                unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
                if pid == lookup.expected_pid
                    && wcm_core::providers::hash_handle(hwnd.0 as isize) == lookup.expected_hash
                {
                    lookup.window = Some(hwnd);
                }
                BOOL(1)
            }
            let mut lookup = Lookup {
                expected_pid,
                expected_hash,
                window: None,
            };
            unsafe {
                EnumDesktopWindows(
                    Some(self.0),
                    Some(enumerate),
                    LPARAM((&mut lookup as *mut Lookup<'_>) as isize),
                )
            }
            .unwrap();
            lookup.window.expect(
                "Only the launched fixture PID and inspected window hash may be controlled.",
            )
        }

        fn release(&mut self) -> Result<(), i32> {
            // Disarm Drop before reporting or asserting the first API result.
            let handle = std::mem::take(&mut self.0);
            close_fixture_desktop(
                || unsafe { CloseDesktop(handle) }.map_err(|error| error.code().0),
                |receipt| {
                    use std::io::Write;
                    let _ = writeln!(std::io::stdout(), "owned-fixture-desktop-close={receipt}");
                },
            )
        }

        fn close(mut self) {
            self.release().expect("initial fixture CloseDesktop failed (HRESULT)");
        }

        fn child(&self, parent: HWND, expected_pid: u32, id: i32) -> HWND {
            let hwnd = unsafe { GetDlgItem(Some(parent), id) }.unwrap();
            let mut pid = 0;
            let thread_id = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            assert_ne!(thread_id, 0);
            assert_eq!(
                pid, expected_pid,
                "Readback is limited to the owned fixture."
            );
            hwnd
        }

        fn text(&self, parent: HWND, expected_pid: u32, id: i32) -> String {
            let hwnd = self.child(parent, expected_pid, id);
            let mut buffer = [0u16; 256];
            let length = read_message(
                hwnd,
                WM_GETTEXT,
                WPARAM(buffer.len()),
                LPARAM(buffer.as_mut_ptr() as isize),
            );
            assert!(
                length < buffer.len(),
                "Fixture text must fit the bounded readback."
            );
            String::from_utf16(&buffer[..length]).unwrap()
        }

        fn list_state(&self, parent: HWND, expected_pid: u32) -> (isize, isize) {
            let hwnd = self.child(parent, expected_pid, LIST_ID);
            (
                read_message(hwnd, LB_GETCURSEL, WPARAM(0), LPARAM(0)) as isize,
                read_message(hwnd, LB_GETTOPINDEX, WPARAM(0), LPARAM(0)) as isize,
            )
        }

        fn frame_geometry(&self, parent: HWND, expected_pid: u32) -> FixtureFrameGeometry {
            use wcm_core::providers::dpi;
            let list = self.child(parent, expected_pid, LIST_ID);
            let read_only = self.child(parent, expected_pid, READ_ONLY_ID);
            FixtureFrameGeometry {
                outer:dpi::window_rect_in_screen(parent),
                list_label:dpi::window_rect_in_screen(self.child(parent, expected_pid, LIST_LABEL_ID)),
                list_window:dpi::window_rect_in_screen(list),
                list_client:dpi::client_rect_in_screen(list),
                read_only_window:dpi::window_rect_in_screen(read_only),
                read_only_client:dpi::client_rect_in_screen(read_only),
                read_only_value_matches:Some(self.text(parent, expected_pid, READ_ONLY_ID) == READ_ONLY_VALUE),
            }
        }

        fn prepare_frame(&self, parent: HWND) {
            // Complete the cooperative fixture's pending child paints only before
            // a baseline, and flush the drawing thread's batch on that same thread.
            // Never repaint after a stable-frame or rejected-operation capture.
            assert_eq!(
                read_message(parent, PREPARE_FRAME_MESSAGE, WPARAM(0), LPARAM(0)),
                1,
                "Owned fixture redraw and owner-thread GDI flush must acknowledge before baseline capture.",
            );
        }

        fn paint_progress_after_pair(&self, parent: HWND, expected_pid: u32) -> Value {
            self.paint_progress_snapshot(
                parent, expected_pid, "sequential_owner_requests_after_both_original_ipc_frames",
            )
        }

        fn paint_progress_snapshot(&self, parent: HWND, expected_pid: u32, scope: &str) -> Value {
            let mut pid = 0;
            let owner_thread = unsafe { GetWindowThreadProcessId(parent, Some(&mut pid)) };
            assert_ne!(owner_thread, 0);
            assert_eq!(pid, expected_pid, "Paint observations must stay in the owned fixture.");
            let reads: Vec<_> = (1..=17)
                .map(|selector| read_message(
                    parent, READ_PAINT_PROGRESS_MESSAGE, WPARAM(selector), LPARAM(0),
                ))
                .collect();
            assert_eq!(reads[6], owner_thread as usize);
            let update_regions: Vec<_> = [
                ("root", parent),
                ("button", self.child(parent, expected_pid, 77)),
                ("edit", self.child(parent, expected_pid, EDIT_ID)),
                ("list", self.child(parent, expected_pid, LIST_ID)),
                ("readOnly", self.child(parent, expected_pid, READ_ONLY_ID)),
                ("label", self.child(parent, expected_pid, LIST_LABEL_ID)),
            ].into_iter().map(|(name, hwnd)| json!({
                "control":name,
                "updateRegionNonempty":unsafe { GetUpdateRect(hwnd, None, false) }.as_bool(),
            })).collect();
            json!({
                "observationScope":scope,
                "callbackCountScope":"fixture_parent_and_label_callbacks_not_print_window_api_calls",
                "ownerProcessId":pid,"ownerThreadId":owner_thread,
                "observingProcessId":std::process::id(),
                "observingThreadId":unsafe { GetCurrentThreadId() },
                "paintCallbackEntries":reads[0],"paintCallbackReturns":reads[1],
                "printCallbackEntries":reads[2],"printCallbackReturns":reads[3],
                "printClientCallbackEntries":reads[4],"printClientCallbackReturns":reads[5],
                "labelPaintCallbackEntries":reads[9],"labelPaintCallbackReturns":reads[10],
                "labelPrintCallbackEntries":reads[11],"labelPrintCallbackReturns":reads[12],
                "labelPrintClientCallbackEntries":reads[13],"labelPrintClientCallbackReturns":reads[14],
                "ownerGdiBatchLimit":reads[15],
                "ownerOriginalGdiBatchLimit":reads[16],
                "ownerGdiBatchPolicyScope":"fixture_drawing_thread_only_not_capture_thread_or_arbitrary_apps",
                "explicitOwnerGdiFlushAttempts":reads[7],
                "explicitOwnerGdiFlushAcknowledgements":reads[8],
                "explicitOwnerGdiFlushScope":"cooperative_prepare_frame_callback",
                "updateRegionObservationScope":"GetUpdateRect_bErase_false_snapshots",
                "updateRegions":update_regions,
                "frameStabilityVerified":false,"frameFreshnessVerified":false,
                "strictSessionAcceptancePerformed":false,
            })
        }
    }

    fn read_message(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> usize {
        let mut result = 0;
        let completed = unsafe {
            SendMessageTimeoutW(
                hwnd,
                message,
                wp,
                lp,
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                1_000,
                Some(&mut result),
            )
        };
        assert_ne!(completed.0, 0, "Owned fixture readback must complete.");
        result
    }

    fn invoke_receipt(result: &Value) -> Value {
        let parent = if result["ok"] == true { &result["data"] } else { &result["evidence"] };
        let mut record = setup_receipt(result);
        for key in [
            "workerNativeRoute", "dispatchStage", "dispatchPrimitiveAttempts", "dispatchPrimitiveAcknowledgements",
            "preDispatchWindowIdentityVerified", "postDispatchWindowIdentityVerified", "workerBackgroundSafe",
        ] {
            record[key] = parent[key].clone();
        }
        for key in ["windowMinimizedBefore", "windowMinimizedAfter", "windowStateChanged"] {
            record[key] = parent["workerResult"][key].clone();
        }
        record["expectedTitleObserved"] = Value::Null;
        record["expectedMarkerResultVerified"] = Value::Null;
        record
    }

    fn semantic_evidence(result: &Value) -> Value {
        let data = if result["ok"] == json!(true) {
            &result["data"]
        } else {
            &result["evidence"]
        };
        json!({
            "dispatched":data["dispatched"],
            "dispatchStage":data["dispatchStage"],
            "lastDispatchPrimitive":data["lastDispatchPrimitive"],
            "primitiveAttempts":data["dispatchPrimitiveAttempts"],
            "primitiveAcknowledgements":data["dispatchPrimitiveAcknowledgements"],
            "workerNativeRoute":data["workerNativeRoute"],
            "providerVerified":data["verified"],
            "valueReadBefore":data["valueReadBefore"], "valueReadAfter":data["valueReadAfter"],
            "valueChangeObserved":data["valueChangeObserved"],
            "expectedValueObserved":data["expectedValueObserved"], "valueVerified":data["valueVerified"],
            "selectionMatchMode":data["selectionMatchMode"], "itemSelectedBefore":data["itemSelectedBefore"],
            "itemSelectedAfter":data["itemSelectedAfter"], "selectionChangeObserved":data["selectionChangeObserved"],
            "selectionVerified":data["selectionVerified"],
            "foregroundPreserved":data["foregroundPreserved"],
            "cursorPreserved":data["cursorPreserved"],
            "backgroundSafe":data["backgroundSafe"],
            "workerBackgroundSafe":data["workerBackgroundSafe"],
            "windowStateChanged":data["workerResult"]["windowStateChanged"],
            "preDispatchWindowIdentityVerified":data["preDispatchWindowIdentityVerified"],
            "postDispatchWindowIdentityVerified":data["postDispatchWindowIdentityVerified"],
            "workerSessionObservationReason":data["workerResult"]["sessionObservationReason"],
        })
    }

    impl Drop for FixtureDesktop {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.release()));
            }
        }
    }

    fn await_minimized(runtime: &Runtime, id: &str, hash: &str, expected: bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let inspect = good(runtime, json!({"action":"inspect","sessionId":id}));
            if let Some(window) =
                inspect["data"]["windows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|window| {
                        window["windowHandleHash"] == json!(hash)
                            && window["minimized"] == json!(expected)
                    })
            {
                return window.clone();
            }
            assert!(
                Instant::now() < deadline,
                "Expected owned fixture minimized={expected}: {inspect}"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    struct OwnedFixture {
        runtime: Runtime,
        created: Value,
        started: Value,
        launched: Value,
        id: String,
        hash: String,
        desktop: FixtureDesktop,
        fixture_pid: u32,
        hwnd: HWND,
    }

    fn start_owned_fixture() -> OwnedFixture {
        let mut args = vec!["--owned-control-fixture"];
        if std::env::args().any(|arg| arg == "--selection-readback-fixture") {
            args.push("--duplicate-list-item");
        }
        if std::env::args().any(|arg| arg == "--batched-fixture-draws") {
            args.push("--batched-fixture-draws");
        }
        start_owned_fixture_with_args(&args)
    }

    fn start_owned_worker() -> (Runtime, Value, Value, String) {
        start_owned_worker_with_memory_limit(512)
    }

    fn start_owned_worker_with_memory_limit(memory_mib: u64) -> (Runtime, Value, Value, String) {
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
        let created = setup_call(
            &runtime,
            json!({"action":"create","ttlMs":30_000.0,"memoryLimitMiB":memory_mib}),
        );
        let id = created["data"]["sessionId"].as_str().unwrap().to_string();
        let session = owned_session_guard(&runtime, &id);
        assert_eq!(
            created["data"]["expiresAt"].as_i64().unwrap() - created["data"]["createdAt"].as_i64().unwrap(),
            30_000,
        );
        assert_eq!(created["data"]["memoryLimitMiB"], json!(memory_mib));
        let blocked = call(&runtime, json!({"action":"startWorker","sessionId":id}));
        assert_eq!(blocked["error"]["code"], json!("intrusive_ack_required"));
        assert_eq!(blocked["evidence"]["requestSubmitted"], json!(false));
        let started = setup_call(
            &runtime,
            json!({
                "action":"startWorker","sessionId":id,
                "acknowledgeIntrusive":true,"reason":"Controlled owned-desktop IPC acceptance."
            }),
        );
        assert_eq!(started["data"]["workerReady"], json!(true));
        assert_eq!(started["data"]["workerRequestSubmitted"], true);
        assert_eq!(started["data"]["workerRequestCompleted"], true);
        assert_eq!(started["data"]["workerInitializationVerified"], true);
        assert_eq!(started["data"]["workerDesktopVerified"], json!(true));
        assert_eq!(started["data"]["workerProcessJobVerified"], json!(true));
        assert_eq!(
            started["data"]["workerVersion"],
            json!(wcm_core::SERVER_VERSION)
        );
        session.handoff();
        (runtime, created, started, id)
    }

    pub(super) fn worker_startup_fixture() {
        let (runtime, created, started, id) = start_owned_worker();
        let session = owned_session_guard(&runtime, &id);
        let inspected = setup_call(&runtime, json!({"action":"inspect","sessionId":id}));
        let closed = session.close();
        let data = &started["data"];
        let last = &inspected["data"]["lastOperation"];
        assert_eq!(last["action"], "startWorker");
        for key in ["workerRequestSubmitted", "workerRequestCompleted", "workerInitializationVerified",
            "workerReady", "workerJobAdmissionVerified", "workerProcessCreationSucceeded"] {
            assert_eq!(last[key], true, "{key}");
            assert_eq!(data[key], true, "{key}");
        }
        assert_eq!(last["workerProcessId"], data["workerProcessId"]);
        assert_eq!(data["verified"], false);
        assert_eq!(data["visualChangeObserved"], Value::Null);
        assert_eq!(inspected["data"]["launchCount"], 0);
        assert_eq!(closed["data"]["closed"], true);
        assert_eq!(closed["data"]["processCleanupVerified"], true);
        let cleanup = &closed["data"]["workerCleanup"];
        assert_eq!(cleanup["workerExitObserved"], true);
        assert_eq!(cleanup["workerExitObservedBeforeJobCleanup"], true);
        assert_eq!(cleanup["workerExitCode"], 0);
        assert_eq!(cleanup["workerTerminationAttempted"], false);
        assert_eq!(cleanup["workerIoReleased"], true);
        assert_eq!(closed["data"]["activeJobProcessesBeforeTermination"], 0);
        assert_eq!(closed["data"]["dispatched"], false);
        assert_eq!(closed["data"]["dispatchPrimitiveAttempts"], 0);
        for result in [&created, &started, &inspected, &closed] {
            let stage = &result["data"];
            assert_eq!(stage["systemInputDispatched"], false);
            assert_eq!(stage["desktopSwitchAttempted"], false);
            if stage["foregroundPreserved"] != true || stage["cursorPreserved"] != true {
                assert_eq!(stage["backgroundSafe"], false);
                assert!(stage["sessionObservationReason"].is_string());
            }
            println!("{}", json!({
                "stage":stage["action"], "foregroundPreserved":stage["foregroundPreserved"],
                "cursorPreserved":stage["cursorPreserved"], "backgroundSafe":stage["backgroundSafe"],
                "sessionObservationReason":stage["sessionObservationReason"], "causeEstablished":false,
            }));
        }
        println!("{}", json!({
            "workerInitializationVerified":data["workerInitializationVerified"],
            "workerExitObserved":cleanup["workerExitObserved"], "workerIoReleased":cleanup["workerIoReleased"],
            "workerExitObservedBeforeJobCleanup":cleanup["workerExitObservedBeforeJobCleanup"],
            "workerExitCode":cleanup["workerExitCode"],
            "workerTerminationAttempted":cleanup["workerTerminationAttempted"],
            "closeDispatched":closed["data"]["dispatched"],
            "closeDispatchPrimitiveAttempts":closed["data"]["dispatchPrimitiveAttempts"],
            "launchCount":inspected["data"]["launchCount"], "verified":data["verified"],
            "visualChangeObserved":data["visualChangeObserved"], "closed":closed["data"]["closed"],
        }));
    }

    fn start_owned_fixture_with_args(arguments: &[&str]) -> OwnedFixture {
        start_owned_fixture_executable(&std::env::current_exe().unwrap(), arguments, Duration::from_secs(3), 512)
    }

    fn start_owned_fixture_executable(executable: &std::path::Path, arguments: &[&str], startup_timeout: Duration, memory_mib: u64) -> OwnedFixture {
        let (runtime, created, started, id) = start_owned_worker_with_memory_limit(memory_mib);
        // Declare this before the desktop so unwinding releases the controller's handle first.
        let session = owned_session_guard(&runtime, &id);
        let launched = setup_call(
            &runtime,
            json!({
                "action":"launch","sessionId":id,"executable":executable.to_string_lossy(),
                "arguments":arguments,
                "acknowledgeIntrusive":true,"reason":"Launch only the synthetic owned native button."
            }),
        );
        assert_eq!(launched["data"]["processResumeAcknowledged"], json!(true));
        let deadline = Instant::now() + startup_timeout;
        let hash = loop {
            let inspect = setup_call(&runtime, json!({"action":"inspect","sessionId":id}));
            if let Some(target) = inspect["data"]["windows"]
                .as_array()
                .unwrap()
                .iter()
                .find(|window| window["title"] == json!(TITLE) && window["visible"] == json!(true))
            {
                break target["windowHandleHash"].as_str().unwrap().to_string();
            }
            assert!(
                Instant::now() < deadline,
                "Owned fixture window was not observed: {}; processes={}", setup_receipt(&inspect), inspect["data"]["processes"]
            );
            thread::sleep(Duration::from_millis(20));
        };
        // This controller only opens the verified fixture's non-input desktop.
        // It does not change the caller's thread desktop or the input desktop.
        let desktop = FixtureDesktop::open(created["data"]["desktopName"].as_str().unwrap());
        let fixture_pid = launched["data"]["processId"].as_u64().unwrap() as u32;
        let hwnd = desktop.window(fixture_pid, &hash);
        session.handoff();
        OwnedFixture { runtime, created, started, launched, id, hash, desktop, fixture_pid, hwnd }
    }

    pub(super) fn window_bounds_fixture() {
        // All window geometry mutations stay on the launched fixture's non-input
        // desktop. The independent reader uses Win32 directly, not tool receipts.
        let before = SessionEndpoint::capture();
        let OwnedFixture { runtime, id, hash, desktop, fixture_pid, hwnd, .. } = start_owned_fixture();
        let session = owned_session_guard(&runtime, &id);
        let raw_desktop = desktop.0.0 as isize;
        let raw_hwnd = hwnd.0 as isize;
        let reader = thread::spawn(move || {
            use windows::Win32::UI::WindowsAndMessaging::{
                GetGUIThreadInfo, GetWindowRect, GUITHREADINFO, GW_HWNDPREV, GW_HWNDNEXT,
                IsIconic, IsZoomed, SW_MAXIMIZE,
            };
            let desk = HDESK(raw_desktop as *mut _);
            unsafe { SetThreadDesktop(desk) }.unwrap();
            assert_eq!(unsafe { GetThreadDesktop(GetCurrentThreadId()) }.unwrap(), desk);
            let hwnd = HWND(raw_hwnd as *mut _);
            let mut pid = 0;
            let owner_thread = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            assert_eq!(pid, fixture_pid);
            assert_ne!(owner_thread, 0);
            let rect = || {
                let previous = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
                assert!(!previous.0.is_null());
                let mut observed = RECT::default();
                let result = unsafe { GetWindowRect(hwnd, &mut observed) };
                assert!(!unsafe { SetThreadDpiAwarenessContext(previous) }.0.is_null());
                assert!(unsafe { AreDpiAwarenessContextsEqual(GetThreadDpiAwarenessContext(), previous) }.as_bool());
                result.unwrap();
                json!({"left":observed.left,"top":observed.top,
                    "width":observed.right-observed.left,"height":observed.bottom-observed.top})
            };
            let stable_state = || {
                let mut info = WINDOWINFO { cbSize: std::mem::size_of::<WINDOWINFO>() as u32, ..Default::default() };
                unsafe { GetWindowInfo(hwnd, &mut info) }.unwrap();
                let mut gui = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
                unsafe { GetGUIThreadInfo(owner_thread, &mut gui) }.unwrap();
                let list = unsafe { GetDlgItem(Some(hwnd), LIST_ID) }.unwrap();
                json!({
                    "previous":unsafe { GetWindow(hwnd, GW_HWNDPREV) }.ok().map(|h| h.0 as isize),
                    "next":unsafe { GetWindow(hwnd, GW_HWNDNEXT) }.ok().map(|h| h.0 as isize),
                    "topmost":info.dwExStyle.0 & WS_EX_TOPMOST.0,
                    "focus":gui.hwndFocus.0 as isize,
                    "active":gui.hwndActive.0 as isize,
                    "selection":read_message(list, LB_GETCURSEL, WPARAM(0), LPARAM(0)),
                })
            };
            let stable = stable_state();
            let mut env = RuntimeEnv::new();
            env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into());
            env.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT".into(), "0".into());
            env.insert("WINDOWS_CONTROL_MCP_ENABLE_WINDOW_RESTORE".into(), "1".into());
            let runtime = Runtime::new(env);
            let set = |bounds: Value, no_op: bool| {
                let mut arguments = bounds.clone();
                arguments["windowHandleHash"] = json!(hash);
                let result = runtime.run_tool("window.setBounds", &arguments);
                assert_eq!(result["ok"], true, "{result:?}");
                for section in ["data","evidence"] {
                    assert_eq!(result[section]["boundsMatched"], true, "{result:?}");
                    assert_eq!(result[section]["targetIdentityMatched"], true);
                    assert_eq!(result[section]["dpiContextRestored"], true);
                    assert_eq!(result[section]["boundsAlreadyMatched"], no_op);
                    assert_eq!(result[section]["boundsVerified"], !no_op);
                    assert_eq!(result[section]["dispatched"], !no_op);
                    assert_eq!(result[section]["boundsSetAcknowledged"], !no_op);
                }
                assert_eq!(rect(), bounds);
                assert_eq!(stable_state(), stable);
                result
            };
            let initial = rect();
            // Independent Win32 readback, under the same PMV2 coordinate contract.
            let previous = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
            assert!(!previous.0.is_null());
            use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
            let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
            assert!(!monitor.0.is_null());
            let mut monitor_info = MONITORINFO { cbSize:std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let monitor_read = unsafe { GetMonitorInfoW(monitor, &mut monitor_info) }.as_bool();
            assert!(!unsafe { SetThreadDpiAwarenessContext(previous) }.0.is_null());
            assert!(monitor_read);
            let listed = runtime.run_tool("window.list", &json!({"processId":fixture_pid,"titleExact":TITLE}));
            assert_eq!(listed["ok"], true, "{listed:?}");
            let windows = listed["data"]["windows"].as_array().unwrap();
            assert_eq!(windows.len(), 1, "{listed:?}");
            let observed = &windows[0]["monitor"];
            assert_eq!(observed["available"], true, "{observed}");
            for (key, rect) in [("bounds", monitor_info.rcMonitor), ("workArea", monitor_info.rcWork)] {
                assert_eq!(observed[key], json!({"left":rect.left,"top":rect.top,
                    "width":i64::from(rect.right)-i64::from(rect.left),
                    "height":i64::from(rect.bottom)-i64::from(rect.top)}));
            }
            assert_eq!(observed["primary"], monitor_info.dwFlags & 1 != 0);
            assert_eq!(observed["dpiContextRestored"], true);
            assert_eq!(observed["coordinateSpace"], "physical_screen");
            assert_eq!(stable_state(), stable);
            let mut moved = initial.clone();
            moved["left"] = json!(-100); moved["top"] = json!(40);
            set(moved.clone(), false);
            let resized = json!({"left":-100,"top":40,"width":800,"height":600});
            set(resized.clone(), false);
            set(resized, true);
            let workflow_bounds = json!({"left":120,"top":140,"width":820,"height":620});
            let mut arguments = workflow_bounds.clone();
            arguments["windowHandleHash"] = json!(hash);
            let workflow = json!({"idempotencyKey":"owned-window-bounds","steps":[
                {"tool":"window.setBounds","arguments":arguments}
            ]});
            let fresh = runtime.run_tool("workflow.run", &workflow);
            assert_eq!(fresh["ok"], true, "{fresh:?}");
            assert_eq!(fresh["evidence"]["stepsRun"], 1);
            assert_eq!(fresh["evidence"]["stepReceipts"]["0"]["result"]["evidence"]["boundsVerified"], true);
            assert_eq!(rect(), workflow_bounds);
            assert_eq!(stable_state(), stable);
            let current = json!({"left":200,"top":210,"width":840,"height":640});
            set(current.clone(), false);
            let replay = runtime.run_tool("workflow.run", &workflow);
            assert_eq!(replay["ok"], true, "{replay:?}");
            assert_eq!(replay["data"]["replayed"], true);
            assert_eq!(replay["evidence"]["stepsRun"], 0);
            assert_eq!(replay["evidence"]["dispatched"], false);
            assert!(replay["evidence"].get("stepReceipts").is_none());
            for key in ["boundsVerified","boundsMatched","boundsSetAcknowledged","boundsAlreadyMatched"] {
                assert!(!serde_json::to_string(&replay).unwrap().contains(&format!("\"{key}\"")), "{replay:?}");
            }
            assert_eq!(rect(), current);
            assert_eq!(stable_state(), stable);
            let failed_workflow = json!({"idempotencyKey":"owned-window-bounds-failed","steps":[
                {"tool":"window.setBounds","arguments":arguments},
                {"tool":"target.read","arguments":{"targetId":"missing"}}
            ]});
            let failed = runtime.run_tool("workflow.run", &failed_workflow);
            assert_eq!(failed["ok"], false, "{failed:?}");
            assert_eq!(failed["error"]["recoverable"], false);
            assert_eq!(failed["evidence"]["stepReceipts"]["0"]["result"]["evidence"]["boundsSetAcknowledged"], true);
            assert_eq!(rect(), workflow_bounds);
            set(current.clone(), false);
            let refused = runtime.run_tool("workflow.run", &failed_workflow);
            assert_eq!(refused["ok"], false, "{refused:?}");
            assert_eq!(refused["error"]["code"], "observation_cancelled");
            assert_eq!(refused["evidence"]["stepsRun"], 0);
            assert_eq!(refused["evidence"]["dispatched"], false);
            assert_eq!(rect(), current);
            assert_eq!(stable_state(), stable);
            for source in ["window.list", "observe.waitFor"] {
                let lookup = if source == "window.list" {
                    json!({"tool":source,"arguments":{"processId":fixture_pid,"titleExact":TITLE,"limit":1}})
                } else {
                    json!({"tool":source,"arguments":{"condition":"window_present","query":{"processId":fixture_pid,"titleExact":TITLE}}})
                };
                let bound_workflow = json!({"idempotencyKey":format!("owned-bounds-bound-{source}"),"steps":[
                    lookup, {"tool":"window.setBounds","windowFromStep":0,"arguments":workflow_bounds}
                ]});
                let bound = runtime.run_tool("workflow.run", &bound_workflow);
                assert_eq!(bound["ok"], true, "{bound:?}");
                assert_eq!(bound["evidence"]["stepsRun"], 2);
                assert_eq!(bound["evidence"]["stepReceipts"]["0"]["windowBindingSatisfied"], true);
                assert_eq!(bound["evidence"]["stepReceipts"]["1"]["windowFromStep"], 0);
                assert_eq!(bound["evidence"]["stepReceipts"]["1"]["result"]["evidence"]["boundsSetAcknowledged"], true);
                assert_eq!(rect(), workflow_bounds);
                assert_eq!(stable_state(), stable);
                set(current.clone(), false);
                // Remove the source match. A replay must neither search nor move again.
                let renamed: Vec<u16> = "Wcm layout replay source changed".encode_utf16().chain(Some(0)).collect();
                unsafe { SetWindowTextW(hwnd, PCWSTR(renamed.as_ptr())) }.unwrap();
                let replay = runtime.run_tool("workflow.run", &bound_workflow);
                let title: Vec<u16> = TITLE.encode_utf16().chain(Some(0)).collect();
                unsafe { SetWindowTextW(hwnd, PCWSTR(title.as_ptr())) }.unwrap();
                assert_eq!(replay["ok"], true, "{replay:?}");
                assert_eq!(replay["data"]["replayed"], true);
                assert_eq!(replay["evidence"]["stepsRun"], 0);
                assert_eq!(replay["evidence"]["dispatched"], false);
                assert!(replay["evidence"].get("stepReceipts").is_none());
                assert_eq!(rect(), current);
                assert_eq!(stable_state(), stable);
                let mut failing = bound_workflow.clone();
                failing["idempotencyKey"] = json!(format!("owned-bounds-bound-failed-{source}"));
                failing["steps"].as_array_mut().unwrap().push(json!({"tool":"target.read","arguments":{"targetId":"missing"}}));
                let failed = runtime.run_tool("workflow.run", &failing);
                assert_eq!(failed["ok"], false, "{failed:?}");
                assert_eq!(failed["evidence"]["failedStepIndex"], 2);
                assert_eq!(failed["error"]["recoverable"], false);
                assert_eq!(rect(), workflow_bounds);
                set(current.clone(), false);
                let refused = runtime.run_tool("workflow.run", &failing);
                assert_eq!(refused["error"]["code"], "observation_cancelled");
                assert_eq!(refused["evidence"]["stepsRun"], 0);
                assert_eq!(refused["evidence"]["dispatched"], false);
                assert_eq!(rect(), current);
                // The fixture has a visible anchor in the same process. A one-row
                // list of both windows must not be mistaken for a unique match.
                let ambiguous = if source == "window.list" {
                    json!({"tool":source,"arguments":{"processId":fixture_pid,"limit":1}})
                } else {
                    json!({"tool":source,"arguments":{"condition":"window_present","query":{"processId":fixture_pid}}})
                };
                for lookup in [ambiguous, json!({"tool":"window.list","arguments":{"processId":fixture_pid,"titleExact":"Wcm missing layout source"}})] {
                    let result = runtime.run_tool("workflow.run", &json!({"steps":[
                        lookup, {"tool":"window.setBounds","windowFromStep":0,"arguments":workflow_bounds}
                    ]}));
                    assert_eq!(result["ok"], false, "{result:?}");
                    assert_eq!(result["evidence"]["stepsRun"], 1);
                    assert_eq!(result["evidence"]["failedStepIndex"], 0);
                    assert_eq!(result["evidence"]["stepReceipts"]["0"]["windowBindingSatisfied"], false);
                    assert_eq!(result["evidence"]["stepReceipts"]["0"]["result"]["evidence"]["dispatched"], false);
                    assert!(result["evidence"]["stepReceipts"].get("1").is_none());
                    assert_eq!(rect(), current);
                    assert_eq!(stable_state(), stable);
                }
            }
            // State-changing calls below stay on this fixture's non-input
            // desktop. Restoration can change that desktop's focus and Z-order,
            // so only each subsequent geometry operation requires a stable state.
            let window_state = || {
                let mut observed_pid = 0;
                assert_eq!(unsafe { GetWindowThreadProcessId(hwnd, Some(&mut observed_pid)) }, owner_thread);
                assert_eq!(observed_pid, fixture_pid);
                (unsafe { IsIconic(hwnd) }.as_bool(), unsafe { IsZoomed(hwnd) }.as_bool())
            };
            let prepare_state = |command, minimized: bool, maximized: Option<bool>| {
                let _ = unsafe { ShowWindow(hwnd, command) };
                let deadline = Instant::now() + Duration::from_secs(1);
                loop {
                    let observed = window_state();
                    if observed.0 == minimized && maximized.is_none_or(|value| observed.1 == value) {
                        break;
                    }
                    assert!(Instant::now() < deadline, "Fixture state setup did not converge: {observed:?}");
                    thread::sleep(Duration::from_millis(10));
                }
            };
            let restore_arguments = |restore_maximized: Option<bool>| {
                let mut arguments = json!({
                    "windowHandleHash":hash, "acknowledgeIntrusive":true,
                    "reason":"Restore only the self-owned non-input desktop fixture.",
                    "expectedImpact":["windowMayRestore"]
                });
                if let Some(value) = restore_maximized { arguments["restoreMaximized"] = json!(value); }
                arguments
            };
            let check_restore = |result: &Value, dispatched: bool, maximized: bool, restore_maximized: bool| {
                assert_eq!(result["ok"], true, "{result}");
                for observed in [&result["data"]["action"], &result["evidence"]] {
                    assert_eq!(observed["restoreMaximized"], restore_maximized, "{result}");
                    assert_eq!(observed["restoreRecommended"], dispatched, "{result}");
                    assert_eq!(observed["restoreApplied"], dispatched, "{result}");
                    assert_eq!(observed["dispatched"], dispatched, "{result}");
                    assert_eq!(observed["verified"], true, "{result}");
                    assert_eq!(observed["maximizedAfter"], maximized, "{result}");
                    assert_eq!(observed["windowIdentityMatched"], true, "{result}");
                }
                assert_eq!(result["data"]["action"]["after"]["minimized"], false);
                assert_eq!(window_state(), (false, maximized));
            };
            let restore = |restore_maximized: Option<bool>, dispatched: bool, maximized: bool| {
                let maximized_before = window_state().1;
                let result = Value::Object(runtime.run_tool("window.restore", &restore_arguments(restore_maximized)));
                check_restore(&result, dispatched, maximized, restore_maximized.unwrap_or(false));
                assert_eq!(result["data"]["action"]["maximizedBefore"], maximized_before);
                assert_eq!(result["evidence"]["maximizedBefore"], maximized_before);
                result
            };
            let layout_after_restore = |expected: Value| {
                // Use integral, scale-aligned fixture geometry. An unaware owner
                // can quantize odd physical positions; the tool must still reject
                // that mismatch rather than relaxing its exact-readback contract.
                let stable_after_restore = stable_state();
                let mut arguments = expected.clone();
                arguments["windowHandleHash"] = json!(hash);
                let result = runtime.run_tool("window.setBounds", &arguments);
                assert_eq!(result["ok"], true, "{result:?}");
                assert_eq!(result["evidence"]["boundsVerified"], true, "{result:?}");
                assert_eq!(result["evidence"]["targetIdentityMatched"], true);
                assert_eq!(rect(), expected);
                assert_eq!(stable_state(), stable_after_restore);
                assert_eq!(window_state(), (false, false));
            };
            assert_eq!(window_state(), (false, false));
            restore(Some(false), false, false);
            restore(Some(true), false, false);
            prepare_state(SW_MAXIMIZE, false, Some(true));
            restore(None, false, true);
            restore(Some(true), true, false);
            layout_after_restore(json!({"left":240,"top":260,"width":800,"height":600}));
            prepare_state(SW_MINIMIZE, true, None);
            restore(None, true, false);
            prepare_state(SW_MAXIMIZE, false, Some(true));
            prepare_state(SW_MINIMIZE, true, None);
            restore(Some(true), true, false);
            layout_after_restore(json!({"left":280,"top":300,"width":820,"height":620}));

            let restore_workflow = json!({
                "idempotencyKey":"owned-window-restore-normal",
                "steps":[{"tool":"window.restore","arguments":restore_arguments(Some(true))}]
            });
            prepare_state(SW_MAXIMIZE, false, Some(true));
            let restored = runtime.run_tool("workflow.run", &restore_workflow);
            assert_eq!(restored["ok"], true, "{restored:?}");
            assert_eq!(restored["evidence"]["stepsRun"], 1);
            assert_eq!(restored["evidence"]["stepReceipts"]["0"]["result"]["evidence"]["restoreApplied"], true);
            assert_eq!(window_state(), (false, false));
            prepare_state(SW_MAXIMIZE, false, Some(true));
            let replay = runtime.run_tool("workflow.run", &restore_workflow);
            assert_eq!(replay["ok"], true, "{replay:?}");
            assert_eq!(replay["data"]["replayed"], true);
            assert_eq!(replay["evidence"]["stepsRun"], 0);
            assert_eq!(replay["evidence"]["dispatched"], false);
            assert!(replay["evidence"].get("stepReceipts").is_none());
            assert_eq!(window_state(), (false, true));

            let mut failed_restore_workflow = restore_workflow.clone();
            failed_restore_workflow["idempotencyKey"] = json!("owned-window-restore-normal-failed");
            failed_restore_workflow["steps"].as_array_mut().unwrap().push(json!({
                "tool":"target.read","arguments":{"targetId":"missing"}
            }));
            let failed = runtime.run_tool("workflow.run", &failed_restore_workflow);
            assert_eq!(failed["ok"], false, "{failed:?}");
            assert_eq!(failed["evidence"]["stepsRun"], 2);
            assert_eq!(failed["evidence"]["failedStepIndex"], 1);
            assert_eq!(failed["error"]["recoverable"], false);
            assert_eq!(failed["evidence"]["stepReceipts"]["0"]["result"]["evidence"]["restoreApplied"], true);
            assert_eq!(window_state(), (false, false));
            prepare_state(SW_MAXIMIZE, false, Some(true));
            let refused = runtime.run_tool("workflow.run", &failed_restore_workflow);
            assert_eq!(refused["ok"], false, "{refused:?}");
            assert_eq!(refused["error"]["code"], "observation_cancelled");
            assert_eq!(refused["evidence"]["stepsRun"], 0);
            assert_eq!(refused["evidence"]["dispatched"], false);
            assert_eq!(window_state(), (false, true));
            restore(Some(true), true, false);
        });
        let outcome = reader.join();
        desktop.close();
        let closed = session.close();
        let after = SessionEndpoint::capture();
        outcome.unwrap();
        assert_eq!(closed["data"]["processCleanupVerified"], true);
        assert_eq!(closed["data"]["workerCleanup"]["workerExitObserved"], true);
        assert_eq!(closed["data"]["workerCleanup"]["workerIoReleased"], true);
        assert_eq!(before.foreground.zip(after.foreground).map(|(a,b)| a == b), Some(true));
        assert_eq!(before.cursor.zip(after.cursor).map(|(a,b)| a == b), Some(true));
        println!("window-bounds={}", json!({"windowBoundsIndependentWin32Readback":true,"windowMonitorIndependentWin32Readback":true,
            "windowBoundsNoopSkippedDispatch":true,"windowBoundsWorkflowReplaySkippedDispatch":true,
            "windowBoundsFailedWorkflowReplaySkippedDispatch":true,"windowBoundsZOrderPreserved":true,
            "windowBoundsListAndWaitBindingsVerified":true,"windowBoundsNonuniqueBindingsStoppedAtSource":true,
            "windowRestoreNormalNoopSkippedDispatch":true,"windowRestoreDefaultPreservedMaximized":true,
            "windowRestoreMaximizedToNormal":true,"windowRestoreMinimizedToNormal":true,
            "windowRestoreMinimizedMaximizedToNormal":true,"windowRestoreThenBoundsVerified":true,
            "windowRestoreWorkflowReplaySkippedDispatch":true,"windowRestoreFailedWorkflowReplaySkippedDispatch":true,
            "windowBoundsFocusPreserved":true,"windowBoundsSelectionPreserved":true,"foregroundPreserved":true,
            "cursorPreserved":true,"cleanupVerified":true}));
    }

    pub(super) fn document_readback_fixture() {
        // WPF exposes its native TextPattern provider. Classic EDIT does not
        // expose TextPattern on all supported Windows versions. No custom UIA
        // provider, user application or user document participates in this test.
        let script = r#"
$ErrorActionPreference = 'Stop'
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class DocumentDesktop {
    [DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();
    [DllImport("user32.dll")] public static extern IntPtr GetThreadDesktop(uint id);
    [DllImport("user32.dll")] public static extern bool GetUserObjectInformationW(IntPtr h, int index, out int value, uint size, IntPtr needed);
}
'@
$desk = [DocumentDesktop]::GetThreadDesktop([DocumentDesktop]::GetCurrentThreadId())
$inputDesktop = 1
if ($desk -eq [IntPtr]::Zero -or -not [DocumentDesktop]::GetUserObjectInformationW($desk, 6, [ref]$inputDesktop, 4, [IntPtr]::Zero) -or $inputDesktop -ne 0) {
    throw 'Input desktop.'
}
Add-Type -AssemblyName PresentationFramework
$window = [System.Windows.Window]::new()
$window.Title = 'Wcm document fixture preparing'
$window.Width = 360; $window.Height = 300
$window.ShowActivated = $false
$panel = [System.Windows.Controls.StackPanel]::new()
foreach ($id in @('83','84','90')) {
    $box = [System.Windows.Controls.TextBox]::new()
    $box.AcceptsReturn = $true; $box.IsReadOnly = $true
    [System.Windows.Automation.AutomationProperties]::SetAutomationId($box, $id)
    if ($id -eq '83') {
        $box.Text = "A😀中文`r`nsecond 😀line"
        $script:documentBox = $box
    } elseif ($id -eq '90') {
        $box.Text = ("段😀中文`r`n" * 12000) + '终'; $box.Height = 40
        $script:longBox = $box
    } else { $script:emptyDocumentBox = $box }
    [void]$panel.Children.Add($box)
}
$script:readProbe = [System.Windows.Controls.TextBox]::new()
$script:readProbe.IsReadOnly = $true
[System.Windows.Automation.AutomationProperties]::SetAutomationId($script:readProbe, '89')
[void]$panel.Children.Add($script:readProbe)
$slider = [System.Windows.Controls.Slider]::new()
$slider.Minimum = -40; $slider.Maximum = 100; $slider.Value = -23.75
$slider.SmallChange = 0.5; $slider.LargeChange = 5
[System.Windows.Automation.AutomationProperties]::SetAutomationId($slider, '85')
[void]$panel.Children.Add($slider)
$progress = [System.Windows.Controls.ProgressBar]::new()
$progress.Minimum = 0; $progress.Maximum = 200; $progress.Value = 72.5
[System.Windows.Automation.AutomationProperties]::SetAutomationId($progress, '86')
[void]$panel.Children.Add($progress)
$tree = [System.Windows.Controls.TreeView]::new()
$parent = [System.Windows.Controls.TreeViewItem]::new()
$parent.Header = 'Expandable parent'
[System.Windows.Automation.AutomationProperties]::SetAutomationId($parent, '87')
$leaf = [System.Windows.Controls.TreeViewItem]::new()
$leaf.Header = 'Leaf child'
[System.Windows.Automation.AutomationProperties]::SetAutomationId($leaf, '88')
[void]$parent.Items.Add($leaf)
[void]$tree.Items.Add($parent)
[void]$panel.Children.Add($tree)
$window.Content = $panel
$window.Add_ContentRendered({
    $script:selectionStart = $script:documentBox.GetCharacterIndexFromLineIndex(1)
    $script:selectedDocumentText = 'second 😀'
    $script:selectionLength = $script:selectedDocumentText.Length
    $script:documentBox.Select($script:selectionStart, $script:selectionLength)
    $script:emptyDocumentBox.Select(0, 0)
    $script:longBox.Select(0, 3)
    if ($script:selectionStart -lt 0 -or
        $script:documentBox.SelectionStart -ne $script:selectionStart -or
        $script:documentBox.SelectionLength -ne $script:selectionLength -or
        $script:documentBox.SelectedText -cne $script:selectedDocumentText -or
        $script:emptyDocumentBox.SelectionStart -ne 0 -or
        $script:emptyDocumentBox.SelectionLength -ne 0) {
        throw 'Invalid initial selection.'
    }
    $script:initialDocumentFocus = [System.Windows.Input.Keyboard]::FocusedElement
    $script:selectionChangedDuringRead = $false
    $script:focusChangedDuringRead = $false
    $script:firstSelectionChange = $null
    function script:Update-DocumentReadProbe {
        param([string]$source)
        if ($script:documentBox.SelectionStart -ne $script:selectionStart -or
            $script:documentBox.SelectionLength -ne $script:selectionLength -or
            $script:emptyDocumentBox.SelectionStart -ne 0 -or
            $script:emptyDocumentBox.SelectionLength -ne 0 -or
            $script:longBox.SelectionStart -ne 0 -or $script:longBox.SelectionLength -ne 3) {
            $script:selectionChangedDuringRead = $true
            if ($null -eq $script:firstSelectionChange) {
                $script:firstSelectionChange = 'source={0},d={1}/{2},want={3}/{4},e={5}/{6}' -f $source,$script:documentBox.SelectionStart,$script:documentBox.SelectionLength,$script:selectionStart,$script:selectionLength,$script:emptyDocumentBox.SelectionStart,$script:emptyDocumentBox.SelectionLength
            }
        }
        if (-not [object]::ReferenceEquals([System.Windows.Input.Keyboard]::FocusedElement, $script:initialDocumentFocus)) {
            $script:focusChangedDuringRead = $true
        }
        $script:readProbe.Text = 'selectionChanged={0};focusChanged={1}' -f $script:selectionChangedDuringRead, $script:focusChangedDuringRead
        if ($null -ne $script:firstSelectionChange) {
            $script:readProbe.Text += ';firstSelectionChange=' + $script:firstSelectionChange
        }
    }
    $script:documentBox.Add_SelectionChanged({ Update-DocumentReadProbe 'd' })
    $script:emptyDocumentBox.Add_SelectionChanged({ Update-DocumentReadProbe 'e' })
    $script:longBox.Add_SelectionChanged({ Update-DocumentReadProbe 'l' })
    $window.Add_GotKeyboardFocus({ Update-DocumentReadProbe 'f+' })
    $window.Add_LostKeyboardFocus({ Update-DocumentReadProbe 'f-' })
    Update-DocumentReadProbe 'init'
    $window.Title = 'Wcm owned worker fixture ready'
})
[void]$window.ShowDialog()
"#;
        // Strip source indentation before base64 encoding to retain the existing
        // conservative CreateProcess argument budget as this fixture grows.
        let script = script.lines().map(str::trim_start).collect::<Vec<_>>().join("\n");
        let encoded = STANDARD.encode(script.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>());
        let powershell = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|directory| directory.join("pwsh.exe"))
            .find(|path| path.is_file()).expect("Document fixture requires PowerShell 7 with WPF on PATH");
        // Mirror the launch preflight's conservative UTF-16 argument budget.
        let arguments = ["-NoProfile", "-NonInteractive", "-STA", "-EncodedCommand", &encoded];
        let launch_units = powershell.to_string_lossy().encode_utf16().count()
            + arguments.iter().map(|argument| argument.encode_utf16().count() * 2 + 3).sum::<usize>();
        assert!(launch_units < 30_000,
            "Document fixture exceeds launch argument budget: {launch_units} UTF-16 units; script={} units, encoded={} bytes",
            script.encode_utf16().count(), encoded.len());
        let before = SessionEndpoint::capture();
        let OwnedFixture { runtime, id, hash, desktop, .. } = start_owned_fixture_executable(
            &powershell, &arguments, Duration::from_secs(15), 1024);
        let session = owned_session_guard(&runtime, &id);
        // Only this fresh reader thread is attached to the fixture desktop. The
        // controller and input desktop stay unchanged. Keep its handle until join.
        let raw_desktop = desktop.0.0 as isize;
        let reader = thread::spawn(move || {
            let desk = HDESK(raw_desktop as *mut _);
            unsafe { SetThreadDesktop(desk) }.unwrap();
            assert_eq!(unsafe { GetThreadDesktop(GetCurrentThreadId()) }.unwrap(), desk);
            let mut env = RuntimeEnv::new();
            env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into());
            env.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT".into(), "0".into());
            let runtime = Runtime::new(env);
            let resolve = |control_id: i32| {
                let result = runtime.run_tool("target.resolve", &json!({
                    // This fixture verifies readback, not search latency. WPF's
                    // first UIA traversal can exceed the default on ARM runners.
                    "kind":"uia", "timeoutMs":5000, "query":{"windowHandleHash":hash,
                        "automationId":control_id.to_string()}
                }));
                assert_eq!(result["ok"], true, "{result:?}");
                result["data"]["targetId"].as_str().unwrap().to_owned()
            };
            let document = resolve(DOCUMENT_ID);
            let empty = resolve(EMPTY_DOCUMENT_ID);
            let read_probe = resolve(89);
            let assert_read_probe_unchanged = |stage: &str| {
                let probe = runtime.run_tool("target.read", &json!({"targetId":read_probe,
                    "includeValue":true,"maxChars":1024,"evidenceLevel":"standard"}));
                assert_eq!(probe["ok"], true, "stage={stage} {probe:?}");
                assert_eq!(probe["data"]["values"][0]["text"],
                    "selectionChanged=False;focusChanged=False", "stage={stage} {probe:?}");
            };
            assert_read_probe_unchanged("after_initial_resolve");
            let mut selection_cases = 0;
            for (max, expected, truncated) in [
                (3, "sec", true),
                (7, "second ", true),
                (8, SELECTED_DOCUMENT_TEXT, false),
                (9, SELECTED_DOCUMENT_TEXT, false),
            ] {
                let result = runtime.run_tool("target.read", &json!({"targetId":document,
                    "includeText":true,"textScope":"selection","maxChars":max,"evidenceLevel":"standard"}));
                assert_eq!(result["ok"], true, "{result:?}");
                let data = &result["data"];
                assert_eq!(data["textScope"], "selection");
                assert_eq!(data["textObservation"], "observed");
                assert_eq!(data["texts"], json!([{"rangeIndex":0,"text":expected}]));
                assert_eq!(data["textReturnedChars"], expected.chars().count());
                assert_eq!(data["textTruncated"], truncated);
                assert_eq!(data["selectionRangeCount"], 1);
                assert_eq!(data["selectionRangesInspected"], 1);
                assert_eq!(data["selectionCollapsedRanges"], 0);
                assert_eq!(data["textReadAttempted"], true);
                assert_eq!(data["valueReadAttempted"], false);
                assert_eq!(data["uiaReadIdentityMatched"], true);
                assert_eq!(result["evidence"]["dispatched"], false);
                assert!(result["evidence"].get("texts").is_none());
                assert!(!serde_json::to_string(&result["evidence"]).unwrap().contains(expected));
                let summary = wcm_core::result::apply_evidence_level(result, None, None);
                assert_eq!(summary["summary"]["textsCount"], 1);
                for section in ["summary", "evidence"] {
                    assert!(summary[section].get("texts").is_none());
                    assert!(summary[section].get("textsPreview").is_none());
                }
                assert!(!serde_json::to_string(&summary).unwrap().contains(expected));
                assert_read_probe_unchanged(&format!("after_selection_read_max_{max}"));
                selection_cases += 1;
            }
            let caret = runtime.run_tool("target.read", &json!({"targetId":empty,
                "includeText":true,"textScope":"selection","evidenceLevel":"standard"}));
            assert_eq!(caret["ok"], true, "{caret:?}");
            assert_eq!(caret["data"]["textObservation"], "observed");
            assert_eq!(caret["data"]["texts"], json!([]));
            assert_eq!(caret["data"]["selectionRangeCount"], 1);
            assert_eq!(caret["data"]["selectionRangesInspected"], 1);
            assert_eq!(caret["data"]["selectionCollapsedRanges"], 1);
            assert_eq!(caret["data"]["textReturnedChars"], 0);
            assert_eq!(caret["data"]["textTruncated"], false);
            assert_read_probe_unchanged("after_empty_selection_read");
            selection_cases += 1;
            let default_document = runtime.run_tool("target.read", &json!({"targetId":document,
                "includeText":true,"maxChars":3,"evidenceLevel":"standard"}));
            assert_eq!(default_document["ok"], true, "{default_document:?}");
            assert_eq!(default_document["data"]["texts"], json!([{"text":"A😀中"}]));
            assert_eq!(default_document["data"]["textTruncated"], true);
            assert_read_probe_unchanged("after_document_read");
            let long_document = resolve(90);
            let expected_document = "段😀中文\r\n".repeat(12000) + "终";
            let mut collected = String::new();
            let mut offset = 0;
            let mut pages = 0;
            loop {
                let result = runtime.run_tool("target.read", &json!({"targetId":long_document,
                    "includeText":true,"textOffset":offset,"maxChars":16384,"evidenceLevel":"standard"}));
                assert_eq!(result["ok"], true, "{result:?}");
                let data = &result["data"];
                assert_eq!(data["textObservation"], "observed");
                assert_eq!(data["textOffset"], offset);
                assert_eq!(data["textOffsetUnit"], "unicode_scalar");
                assert_eq!(data["textConsistency"], "live_sequential_not_snapshot");
                assert_eq!(data["textContinuationLimitReached"], false);
                let page = data["texts"][0]["text"].as_str().unwrap();
                assert_eq!(page, expected_document.chars().skip(offset).take(16384).collect::<String>());
                collected.push_str(page);
                pages += 1;
                assert!(pages <= 5);
                assert!(result["evidence"].get("textNextOffset").is_none());
                assert!(result["evidence"].get("texts").is_none());
                assert_eq!(result["evidence"]["dispatched"], false);
                let next = data["textNextOffset"].as_u64();
                let summary = wcm_core::result::apply_evidence_level(result, None, None);
                let rendered = serde_json::to_string(&summary).unwrap();
                assert!(!rendered.contains("textNextOffset"));
                assert!(!rendered.contains("段😀中文"));
                assert_read_probe_unchanged("after_document_page");
                if let Some(next) = next {
                    assert_eq!(next as usize, offset + 16384);
                    offset = next as usize;
                } else { break; }
            }
            assert_eq!(collected, expected_document);
            assert_eq!(pages, 5);
            let capped = runtime.run_tool("target.read", &json!({"targetId":long_document,
                "includeText":true,"textOffset":65536,"maxChars":1,"evidenceLevel":"standard"}));
            assert_eq!(capped["ok"], true, "{capped:?}");
            assert_eq!(capped["data"]["textTruncated"], true);
            assert_eq!(capped["data"]["textContinuationLimitReached"], true);
            assert!(capped["data"]["textNextOffset"].is_null());
            for (target, offset) in [(&document, DOCUMENT_TEXT.chars().count() + 3), (&empty, 65536)] {
                let eof = runtime.run_tool("target.read", &json!({"targetId":target,
                    "includeText":true,"textOffset":offset,"evidenceLevel":"standard"}));
                assert_eq!(eof["ok"], true, "{eof:?}");
                assert_eq!(eof["data"]["texts"], json!([{"text":""}]));
                assert_eq!(eof["data"]["textTruncated"], false);
                assert_eq!(eof["data"]["textContinuationLimitReached"], false);
                assert!(eof["data"]["textNextOffset"].is_null());
            }
            let assert_workflow_read_content_hidden = |result: &serde_json::Map<String, Value>, content: &str| {
                for level in ["summary", "standard", "debug"] {
                    let view = wcm_core::result::apply_evidence_level(result.clone(), Some(level), None);
                    for section in ["summary", "evidence"] {
                        let rendered = serde_json::to_string(&view[section]).unwrap();
                        assert!(!rendered.contains(content), "level={level} section={section} {view:?}");
                        for field in ["texts", "values", "rangeValues", "scrollValues", "textNextOffset"] {
                            assert!(!rendered.contains(&format!("\"{field}\"")), "level={level} section={section} {view:?}");
                        }
                    }
                    assert_eq!(view.get("data").is_some(), level != "summary");
                    if level != "summary" {
                        assert_eq!(view["data"]["targetReads"], result["data"]["targetReads"]);
                    }
                }
            };
            let assert_workflow_read_replay = |result: &serde_json::Map<String, Value>, index: &str| {
                assert_eq!(result["ok"], true, "{result:?}");
                assert_eq!(result["data"]["replayed"], true);
                assert_eq!(result["evidence"]["stepsRun"], 0);
                assert_eq!(result["evidence"]["dispatched"], false);
                assert!(result["data"].get("targetReads").is_none());
                let metadata = &result["data"]["targetReadSummaries"][index];
                assert_eq!(metadata["readContentOmitted"], true, "{result:?}");
                for field in ["texts", "values", "rangeValues", "scrollValues", "textNextOffset"] {
                    assert!(metadata.get(field).is_none(), "{result:?}");
                }
            };
            let page_workflow = json!({"idempotencyKey":"owned-document-page","evidenceLevel":"standard","steps":[
                {"tool":"target.resolve","arguments":{"kind":"uia","timeoutMs":5000,"windowHandleHash":hash,"query":{"automationId":"90"}}},
                {"tool":"target.read","targetFromStep":0,"arguments":{"includeText":true,"textOffset":16384,"maxChars":8}}
            ]});
            for replayed in [false,true] {
                let result = runtime.run_tool("workflow.run", &page_workflow);
                assert_eq!(result["ok"], true, "{result:?}");
                assert_eq!(result["evidence"]["stepsRun"], if replayed {0} else {2});
                let expected_page: String = expected_document.chars().skip(16384).take(8).collect();
                if replayed {
                    assert_workflow_read_replay(&result, "1");
                    let rendered = serde_json::to_string(&result).unwrap();
                    assert!(!rendered.contains("textNextOffset"));
                    assert!(!rendered.contains("段😀中文"));
                    assert!(!rendered.contains("\"texts\""));
                } else {
                    let page = &result["data"]["targetReads"]["1"];
                    assert_eq!(page["texts"], json!([{"text":expected_page}]));
                    assert_eq!(page["textOffset"], 16384);
                    assert_eq!(page["textNextOffset"], 16392);
                    assert_eq!(page["textReturnedChars"], 8);
                    assert_eq!(page["textTruncated"], true);
                    assert_eq!(page["textObservation"], "observed");
                    assert_workflow_read_content_hidden(&result, &expected_page);
                }
            }
            assert_read_probe_unchanged("after_document_page_workflow_and_replay");
            let selection_workflow = json!({"idempotencyKey":"owned-text-selection-read","evidenceLevel":"standard","steps":[
                {"tool":"target.resolve","arguments":{"kind":"uia","timeoutMs":5000,"windowHandleHash":hash,"query":{"automationId":"83"}}},
                {"tool":"target.read","targetFromStep":0,"arguments":{"includeText":true,"textScope":"selection","maxChars":8}}
            ]});
            let selected_workflow = runtime.run_tool("workflow.run", &selection_workflow);
            assert_eq!(selected_workflow["ok"], true, "{selected_workflow:?}");
            assert_eq!(selected_workflow["evidence"]["stepsRun"], 2);
            assert_eq!(selected_workflow["data"]["targetReads"]["1"]["texts"],
                json!([{"rangeIndex":0,"text":SELECTED_DOCUMENT_TEXT}]));
            assert_eq!(selected_workflow["data"]["targetReads"]["1"]["textTruncated"], false);
            assert_workflow_read_content_hidden(&selected_workflow, SELECTED_DOCUMENT_TEXT);
            assert!(!serde_json::to_string(&selected_workflow["evidence"]["stepReceipts"]).unwrap().contains("\"texts\""));
            assert_read_probe_unchanged("after_selection_workflow");
            let selection_replay = runtime.run_tool("workflow.run", &selection_workflow);
            assert_workflow_read_replay(&selection_replay, "1");
            assert!(!serde_json::to_string(&selection_replay).unwrap().contains(SELECTED_DOCUMENT_TEXT));
            assert_read_probe_unchanged("after_selection_workflow_replay");
            let slider = resolve(85);
            let progress = resolve(86);
            let parent = resolve(87);
            let read_expansion = |target: &str| {
                let result = runtime.run_tool("target.read", &json!({"targetId":target}));
                assert_eq!(result["ok"], true, "{result:?}");
                result["data"]["expansionState"].as_str().expect("readable expansion state").to_owned()
            };
            assert_eq!(read_expansion(&parent), "collapsed");
            for (action, state, no_op) in [
                ("collapse", "collapsed", true), ("expand", "expanded", false),
                ("expand", "expanded", true), ("collapse", "collapsed", false),
            ] {
                let result = runtime.run_tool("action.interact", &json!({
                    "action":action,"targetId":parent,"executionMode":"semantic"
                }));
                assert_eq!(result["ok"], true, "{result:?}");
                for section in ["data", "evidence"] {
                    assert_eq!(result[section]["expansionStateAfter"], state);
                    assert_eq!(result[section]["expansionAlreadySatisfied"], no_op);
                    assert_eq!(result[section]["expansionSetAcknowledged"], !no_op);
                    assert_eq!(result[section]["expansionVerified"], !no_op);
                    assert_eq!(result[section]["dispatched"], !no_op);
                    assert_eq!(result[section]["dispatchPrimitiveAttempts"], usize::from(!no_op));
                    assert_eq!(result[section]["verified"], false);
                    assert_eq!(result[section]["fallbackAttempted"], false);
                }
                assert_eq!(read_expansion(&parent), state);
                let waited = runtime.run_tool("observe.waitFor", &json!({
                    "condition":"uia_expansion_state","expectedExpansionState":state,
                    "query":{"windowHandleHash":hash,"automationId":"87"},
                    "timeoutMs":3000,"intervalMs":50
                }));
                assert_eq!(waited["ok"], true, "{waited:?}");
                for section in ["data","evidence"] {
                    assert_eq!(waited[section]["expansionState"], state);
                    assert_eq!(waited[section]["expectedExpansionState"], state);
                    assert_eq!(waited[section]["conditionVerified"], true);
                    assert_eq!(waited[section]["verified"], false);
                    assert_eq!(waited[section]["dispatched"], false);
                    assert_eq!(waited[section]["captureAttempted"], false);
                    assert_eq!(waited[section]["minimizedWakeAttempted"], false);
                }
            }
            let mismatched = runtime.run_tool("observe.waitFor", &json!({
                "condition":"uia_expansion_state","expectedExpansionState":"expanded",
                "query":{"windowHandleHash":hash,"automationId":"87"},
                "timeoutMs":100,"intervalMs":50
            }));
            assert_eq!(mismatched["error"]["code"], "timeout", "{mismatched:?}");
            assert_eq!(mismatched["evidence"]["conditionVerified"], false);
            assert_eq!(mismatched["evidence"]["dispatched"], false);
            let wait_workflow = json!({"idempotencyKey":"owned-expansion-wait","steps":[{
                "tool":"observe.waitFor","arguments":{
                    "condition":"uia_expansion_state","expectedExpansionState":"collapsed",
                    "query":{"windowHandleHash":hash,"automationId":"87"},"timeoutMs":3000,"intervalMs":50
                }
            }]});
            let workflow_waited = runtime.run_tool("workflow.run", &wait_workflow);
            assert_eq!(workflow_waited["ok"], true, "{workflow_waited:?}");
            let expanded = runtime.run_tool("action.interact", &json!({"action":"expand","targetId":parent}));
            assert_eq!(expanded["ok"], true, "{expanded:?}");
            let wait_replay = runtime.run_tool("workflow.run", &wait_workflow);
            assert_eq!(wait_replay["ok"], true, "{wait_replay:?}");
            assert_eq!(wait_replay["evidence"]["replayed"], true);
            assert_eq!(wait_replay["evidence"]["stepsRun"], 0);
            assert_eq!(read_expansion(&parent), "expanded");
            let leaf = resolve(88);
            assert_eq!(read_expansion(&leaf), "leafNode");
            let leaf_waited = runtime.run_tool("observe.waitFor", &json!({
                "condition":"uia_expansion_state","expectedExpansionState":"leafNode",
                "query":{"windowHandleHash":hash,"automationId":"88"},"timeoutMs":3000,"intervalMs":50
            }));
            assert_eq!(leaf_waited["ok"], true, "{leaf_waited:?}");
            assert_eq!(leaf_waited["data"]["expansionState"], "leafNode");
            assert_eq!(leaf_waited["evidence"]["conditionVerified"], true);
            assert_eq!(leaf_waited["evidence"]["dispatched"], false);
            for action in ["expand", "collapse"] {
                let result = runtime.run_tool("action.interact", &json!({"action":action,"targetId":leaf}));
                assert_eq!(result["error"]["code"], "unsupported_target", "{result:?}");
                assert_eq!(result["evidence"]["dispatched"], false);
                assert_eq!(result["evidence"]["dispatchPrimitiveAttempts"], 0);
            }
            let cached = runtime.run_tool("target.preview", &json!({"targetId":slider}));
            assert!(cached["data"]["target"]["supportedPatterns"].as_array().unwrap().contains(&json!("RangeValue")), "{cached:?}");
            let omitted_range = runtime.run_tool("target.read", &json!({"targetId":slider}));
            assert_eq!(omitted_range["data"]["rangeValueObservation"], "not_requested");
            assert_eq!(omitted_range["data"]["rangeValueReadAttempted"], false);
            assert!(omitted_range["data"].get("rangeValues").is_none());
            for (target, value, min, max, read_only) in [
                (&slider, -23.75, -40.0, 100.0, false),
                (&progress, 72.5, 0.0, 200.0, true),
            ] {
                let result = runtime.run_tool("target.read", &json!({"targetId":target,"includeRangeValue":true,"evidenceLevel":"standard"}));
                assert_eq!(result["ok"], true, "{result:?}");
                assert_eq!(result["data"]["rangeValueObservation"], "observed");
                assert_eq!(result["data"]["rangeValueReadAttempted"], true);
                assert_eq!(result["data"]["rangeValues"][0]["value"].as_f64(), Some(value));
                assert_eq!(result["data"]["rangeValues"][0]["minimum"].as_f64(), Some(min));
                assert_eq!(result["data"]["rangeValues"][0]["maximum"].as_f64(), Some(max));
                assert_eq!(result["data"]["rangeValues"][0]["isReadOnly"], read_only);
                if target == &slider {
                    assert_eq!(result["data"]["rangeValues"][0]["smallChange"].as_f64(), Some(0.5));
                    assert_eq!(result["data"]["rangeValues"][0]["largeChange"].as_f64(), Some(5.0));
                }
                assert_eq!(result["data"]["valueReadAttempted"], false);
                assert_eq!(result["data"]["textReadAttempted"], false);
                assert!(result["evidence"].get("rangeValues").is_none());
                let summary = wcm_core::result::apply_evidence_level(result, None, None);
                assert_eq!(summary["summary"]["rangeValuesCount"], 1);
                assert!(summary["summary"].get("rangeValues").is_none());
                assert!(!serde_json::to_string(&summary).unwrap().contains(&value.to_string()));
            }
            let unsupported = runtime.run_tool("target.read", &json!({"targetId":document,"includeRangeValue":true}));
            assert_eq!(unsupported["ok"], true, "{unsupported:?}");
            assert_eq!(unsupported["data"]["rangeValueObservation"], "unsupported_pattern");
            assert_eq!(unsupported["data"]["rangeValueReadAttempted"], false);
            assert!(unsupported["data"].get("rangeValues").is_none());
            let omitted = runtime.run_tool("target.read", &json!({"targetId":document}));
            assert_eq!(omitted["ok"], true, "{omitted:?}");
            assert_eq!(omitted["data"]["textReadAttempted"], false);
            assert_eq!(omitted["data"]["textObservation"], "not_requested");
            assert!(omitted["data"].get("texts").is_none());
            let full_length = DOCUMENT_TEXT.chars().count();
            let mut cases = 0;
            for (target, max, expected, truncated) in [
                (&document, 3, "A😀中", true),
                (&document, full_length, DOCUMENT_TEXT, false),
                (&document, full_length + 1, DOCUMENT_TEXT, false),
                (&empty, 4, "", false),
            ] {
                let result = runtime.run_tool("target.read", &json!({"targetId":target,
                    "includeText":true, "maxChars":max}));
                assert_eq!(result["ok"], true, "{result:?}");
                let data = &result["data"];
                assert_eq!(data["textObservation"], "observed", "{data}");
                assert_eq!(data["texts"], json!([{"text":expected}]));
                assert_eq!(data["textReturnedChars"], expected.chars().count());
                assert_eq!(data["textTruncated"], truncated);
                assert_eq!(data["textReadAttempted"], true);
                assert_eq!(data["valueReadAttempted"], false);
                assert_eq!(data["uiaReadIdentityMatched"], true);
                assert!(result["evidence"].get("texts").is_none());
                let summary = wcm_core::result::apply_evidence_level(result, None, None);
                assert_eq!(summary["summary"]["textsCount"], 1);
                for section in ["summary", "evidence"] {
                    for key in ["texts", "textsPreview"] {
                        assert!(summary[section].get(key).is_none(), "{summary:?}");
                    }
                }
                let serialized = serde_json::to_string(&summary).unwrap();
                assert!(!serialized.contains("A😀中"));
                assert!(!serialized.contains(SELECTED_DOCUMENT_TEXT));
                cases += 1;
            }
            let range_read = |target: &str| {
                let result = runtime.run_tool("target.read", &json!({"targetId":target,"includeRangeValue":true}));
                assert_eq!(result["ok"], true, "{result:?}");
                result["data"]["rangeValues"][0]["value"].as_f64().unwrap()
            };
            for value in [-12.5, -40.0, 100.0] {
                let result = runtime.run_tool("action.interact", &json!({
                    "action":"setRangeValue","targetId":slider,"rangeValue":value,"executionMode":"semantic"
                }));
                assert_eq!(result["ok"], true, "{result:?}");
                for section in ["data","evidence"] {
                    assert_eq!(result[section]["rangeValueSetAcknowledged"], true);
                    assert_eq!(result[section]["rangeValueVerified"], true);
                    assert_eq!(result[section]["dispatchPrimitiveAttempts"], 1);
                    assert_eq!(result[section]["dispatchPrimitiveAcknowledgements"], 1);
                    assert_eq!(result[section]["verified"], false);
                    assert_eq!(result[section]["fallbackAttempted"], false);
                    for field in ["rangeValue","rangeValues","value","minimum","maximum"] {
                        assert!(result[section].get(field).is_none());
                    }
                }
                assert_eq!(range_read(&slider), value);
            }
            for (target, value, expected, code) in [
                (&slider, -40.5, 100.0, "validation_failed"),
                (&slider, 100.5, 100.0, "validation_failed"),
                (&progress, 80.0, 72.5, "unsupported_target"),
            ] {
                let result = runtime.run_tool("action.interact", &json!({
                    "action":"setRangeValue","targetId":target,"rangeValue":value
                }));
                assert_eq!(result["ok"], false, "{result:?}");
                assert_eq!(result["error"]["code"], code);
                assert_eq!(result["evidence"]["dispatched"], false);
                assert_eq!(result["evidence"]["dispatchPrimitiveAttempts"], 0);
                assert_eq!(range_read(target), expected);
            }
            let workflow = json!({"idempotencyKey":"owned-range-workflow","evidenceLevel":"standard","steps":[
                {"tool":"target.resolve","arguments":{"kind":"uia","timeoutMs":5000,"windowHandleHash":hash,"query":{"automationId":"85"}}},
                {"tool":"action.interact","targetFromStep":0,"arguments":{"action":"setRangeValue","rangeValue":-12.5}},
                {"tool":"target.read","targetFromStep":0,"arguments":{"includeRangeValue":true}}
            ]});
            let result = runtime.run_tool("workflow.run", &workflow);
            assert_eq!(result["ok"], true, "{result:?}");
            assert_eq!(result["evidence"]["stepsRun"], 3);
            assert_eq!(result["evidence"]["stepReceipts"]["1"]["result"]["evidence"]["rangeValueVerified"], true);
            assert!(!serde_json::to_string(&result["evidence"]["stepReceipts"]).unwrap().contains("rangeValues"));
            let range_page = &result["data"]["targetReads"]["2"];
            assert_eq!(range_page["rangeValueObservation"], "observed");
            assert_eq!(range_page["rangeValues"][0]["value"].as_f64(), Some(-12.5));
            assert_eq!(range_page["rangeValues"][0]["minimum"].as_f64(), Some(-40.0));
            assert_eq!(range_page["rangeValues"][0]["maximum"].as_f64(), Some(100.0));
            assert_workflow_read_content_hidden(&result, "-12.5");
            // The existing slider provides a controlled state change without
            // editing the read-only document or disturbing its selection.
            let read_workflow = json!({"idempotencyKey":"owned-range-read-output","evidenceLevel":"standard","steps":[
                {"tool":"target.resolve","arguments":{"kind":"uia","timeoutMs":5000,"windowHandleHash":hash,"query":{"automationId":"85"}}},
                {"tool":"target.read","targetFromStep":0,"arguments":{"includeRangeValue":true}}
            ]});
            let read_before_change = runtime.run_tool("workflow.run", &read_workflow);
            assert_eq!(read_before_change["ok"], true, "{read_before_change:?}");
            assert_eq!(read_before_change["evidence"]["stepsRun"], 2);
            assert_eq!(read_before_change["data"]["targetReads"]["1"]["rangeValues"][0]["value"].as_f64(), Some(-12.5));
            assert_workflow_read_content_hidden(&read_before_change, "-12.5");
            let intervening = runtime.run_tool("action.interact", &json!({
                "action":"setRangeValue","targetId":slider,"rangeValue":20.25
            }));
            assert_eq!(intervening["ok"], true, "{intervening:?}");
            assert_eq!(range_read(&slider), 20.25);
            let replay = runtime.run_tool("workflow.run", &workflow);
            assert_workflow_read_replay(&replay, "2");
            assert!(!serde_json::to_string(&replay).unwrap().contains("-12.5"));
            assert_eq!(range_read(&slider), 20.25);
            let read_replay = runtime.run_tool("workflow.run", &read_workflow);
            assert_workflow_read_replay(&read_replay, "1");
            for content in ["-12.5", "20.25"] {
                assert!(!serde_json::to_string(&read_replay).unwrap().contains(content));
            }
            let mut fresh_read_workflow = read_workflow.clone();
            fresh_read_workflow["idempotencyKey"] = json!("owned-range-read-output-current");
            let read_after_change = runtime.run_tool("workflow.run", &fresh_read_workflow);
            assert_eq!(read_after_change["ok"], true, "{read_after_change:?}");
            assert_eq!(read_after_change["data"]["replayed"], false);
            assert_eq!(read_after_change["evidence"]["stepsRun"], 2);
            assert_eq!(read_after_change["data"]["targetReads"]["1"]["rangeValues"][0]["value"].as_f64(), Some(20.25));
            assert_workflow_read_content_hidden(&read_after_change, "20.25");
            assert_read_probe_unchanged("after_workflow_target_read_outputs_and_replay");
            (cases, selection_cases)
        });
        let outcome = reader.join();
        desktop.close();
        let closed = session.close();
        let after = SessionEndpoint::capture();
        let (cases, selection_cases) = outcome.unwrap();
        assert_eq!(closed["data"]["processCleanupVerified"], true);
        assert_eq!(before.foreground.zip(after.foreground).map(|(a,b)| a == b), Some(true));
        assert_eq!(before.cursor.zip(after.cursor).map(|(a,b)| a == b), Some(true),
            "Document/range/expansion assertions completed; cursor {:?} -> {:?}, input tick {:?} -> {:?}; cause not established",
            before.cursor, after.cursor, before.input_tick, after.input_tick);
        println!("document-readback={}", json!({"documentCasesPassed":cases,"textSelectionCasesPassed":selection_cases,
            "textSelectionWorkflowReplaySkippedRead":true,"textSelectionPreserved":true,"textSelectionFocusPreserved":true,"rangeValueCasesPassed":3,
            "rangeValueWriteCasesPassed":9,"rangeValueWorkflowReplaySkippedDispatch":true,
            "workflowTargetReadDocumentPageReturned":true,"workflowTargetReadSelectionReturned":true,
            "workflowTargetReadRangeReturned":true,"workflowTargetReadSummaryOmittedContent":true,
            "workflowTargetReadReplayOmittedContent":true,"workflowTargetReadNewKeyObservedChangedRange":true,
            "expansionCasesPassed":7,
            "expansionWaitCasesPassed":7,"expansionWaitWorkflowReplaySkippedRead":true,
            "cleanupVerified":true, "foregroundPreserved":true, "cursorPreserved":true}));
    }

    pub(super) fn scroll_state_fixture() {
        scroll_state_fixture_with_percent(false);
    }

    pub(super) fn scroll_percent_fixture() {
        scroll_state_fixture_with_percent(true);
    }

    fn scroll_state_fixture_with_percent(write_percent: bool) {
        let script = r#"
using namespace System.Windows.Controls
$ErrorActionPreference = 'Stop'
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class ScrollStateDesktop {
    [DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();
    [DllImport("user32.dll")] public static extern IntPtr GetThreadDesktop(uint id);
    [DllImport("user32.dll")] public static extern bool GetUserObjectInformationW(IntPtr h, int index, out int value, uint size, IntPtr needed);
}
'@
$desk = [ScrollStateDesktop]::GetThreadDesktop([ScrollStateDesktop]::GetCurrentThreadId())
$inputDesktop = 1
if ($desk -eq [IntPtr]::Zero -or -not [ScrollStateDesktop]::GetUserObjectInformationW($desk, 6, [ref]$inputDesktop, 4, [IntPtr]::Zero) -or $inputDesktop -ne 0) {
    throw 'Scroll state fixture requires a non-input desktop.'
}
Add-Type -AssemblyName PresentationFramework
$window = [System.Windows.Window]::new()
$window.Title = 'Wcm scroll state preparing'
$window.Width = 400; $window.Height = 320; $window.ShowActivated = $false
$panel = [DockPanel]::new()
$script:probe = [TextBox]::new()
$script:probe.IsReadOnly = $true; $script:probe.Height = 24
[System.Windows.Automation.AutomationProperties]::SetAutomationId($script:probe, 'ScrollStateProbe')
[DockPanel]::SetDock($script:probe, [Dock]::Bottom)
[void]$panel.Children.Add($script:probe)
$script:positionProbe = [TextBox]::new()
$script:positionProbe.IsReadOnly = $true; $script:positionProbe.Height = 24
[System.Windows.Automation.AutomationProperties]::SetAutomationId($script:positionProbe, 'ScrollPositionProbe')
[DockPanel]::SetDock($script:positionProbe, [Dock]::Bottom)
[void]$panel.Children.Add($script:positionProbe)
$script:selectionBox = [TextBox]::new()
$script:selectionBox.Text = 'fixture selected text'; $script:selectionBox.IsReadOnly = $true
[DockPanel]::SetDock($script:selectionBox, [Dock]::Bottom)
[void]$panel.Children.Add($script:selectionBox)
$end = [Button]::new()
$end.Content = 'Fixture move to end'
[System.Windows.Automation.AutomationProperties]::SetAutomationId($end, 'ScrollStateEnd')
[DockPanel]::SetDock($end, [Dock]::Bottom)
[void]$panel.Children.Add($end)
$script:viewer = [ScrollViewer]::new()
$script:viewer.HorizontalScrollBarVisibility = [ScrollBarVisibility]::Visible
$script:viewer.VerticalScrollBarVisibility = [ScrollBarVisibility]::Visible
$content = [Border]::new()
$content.Width = 2000; $content.Height = 1400
$script:viewer.Content = $content
[System.Windows.Automation.AutomationProperties]::SetAutomationId($script:viewer, 'ScrollStateViewer')
[void]$panel.Children.Add($script:viewer)
$window.Content = $panel
$script:transitioning = $true
function script:Update-ScrollStateProbe {
    if ($script:transitioning) { return }
    if ($script:viewer.HorizontalOffset -ne $script:expectedX -or $script:viewer.VerticalOffset -ne $script:expectedY) { $script:scrollChanged = $true }
    if (-not [object]::ReferenceEquals([System.Windows.Input.Keyboard]::FocusedElement, $script:expectedFocus)) { $script:focusChanged = $true }
    if ($script:selectionBox.SelectionStart -ne 8 -or $script:selectionBox.SelectionLength -ne 8) { $script:selectionChanged = $true }
    $script:probe.Text = '{0};scroll={1};focus={2};selection={3}' -f $script:stage, $script:scrollChanged, $script:focusChanged, $script:selectionChanged
    $culture = [System.Globalization.CultureInfo]::InvariantCulture
    $horizontal = (100.0 * $script:viewer.HorizontalOffset / $script:viewer.ScrollableWidth).ToString('R', $culture)
    $vertical = (100.0 * $script:viewer.VerticalOffset / $script:viewer.ScrollableHeight).ToString('R', $culture)
    $script:positionProbe.Text = $horizontal + ';' + $vertical
}
function script:Start-ScrollStateSample($stage) {
    $script:stage = $stage
    $script:expectedX = $script:viewer.HorizontalOffset
    $script:expectedY = $script:viewer.VerticalOffset
    $script:expectedFocus = [System.Windows.Input.Keyboard]::FocusedElement
    $script:scrollChanged = $false; $script:focusChanged = $false; $script:selectionChanged = $false
    $script:transitioning = $false
    Update-ScrollStateProbe
}
$script:viewer.Add_ScrollChanged({ Update-ScrollStateProbe })
$script:selectionBox.Add_SelectionChanged({ Update-ScrollStateProbe })
$window.Add_GotKeyboardFocus({ Update-ScrollStateProbe })
$window.Add_LostKeyboardFocus({ Update-ScrollStateProbe })
$end.Add_Click({
    $script:transitioning = $true
    $script:viewer.ScrollToHorizontalOffset($script:viewer.ScrollableWidth)
    $script:viewer.ScrollToVerticalOffset($script:viewer.ScrollableHeight)
    $window.UpdateLayout()
    [void]$window.Dispatcher.BeginInvoke([System.Windows.Threading.DispatcherPriority]::ContextIdle, [Action]{ Start-ScrollStateSample 'end' })
})
$window.Add_ContentRendered({
    $window.UpdateLayout()
    if ($script:viewer.ScrollableWidth -le 0 -or $script:viewer.ScrollableHeight -le 0) { throw 'Both fixture axes must scroll.' }
    [void]$window.Activate()
    [void]$script:selectionBox.Focus()
    $script:selectionBox.Select(8, 8)
    [void]$window.Dispatcher.BeginInvoke([System.Windows.Threading.DispatcherPriority]::ContextIdle, [Action]{
        if (-not [object]::ReferenceEquals([System.Windows.Input.Keyboard]::FocusedElement, $script:selectionBox)) { throw 'Fixture focus baseline unavailable.' }
        Start-ScrollStateSample 'start'
        $window.Title = 'Wcm owned worker fixture ready'
    })
})
[void]$window.ShowDialog()
"#;
        // Indentation is insignificant in this script; keep its encoded form within
        // the owned worker's command-line budget without relaxing that boundary.
        let script = script.lines().map(str::trim_start).collect::<Vec<_>>().join("\n");
        let encoded = STANDARD.encode(script.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>());
        let powershell = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|directory| directory.join("pwsh.exe"))
            .find(|path| path.is_file()).expect("Scroll state fixture requires PowerShell 7 with WPF on PATH");
        let before = SessionEndpoint::capture();
        let OwnedFixture { runtime, id, hash, desktop, .. } = start_owned_fixture_executable(
            &powershell, &["-NoProfile", "-NonInteractive", "-STA", "-EncodedCommand", &encoded], Duration::from_secs(15), 1024);
        let session = owned_session_guard(&runtime, &id);
        let raw_desktop = desktop.0.0 as isize;
        let reader = thread::spawn(move || {
            let desk = HDESK(raw_desktop as *mut _);
            unsafe { SetThreadDesktop(desk) }.unwrap();
            assert_eq!(unsafe { GetThreadDesktop(GetCurrentThreadId()) }.unwrap(), desk);
            let mut env = RuntimeEnv::new();
            env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into());
            env.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT".into(), "0".into());
            let runtime = Runtime::new(env);
            let resolve = |automation_id: &str| {
                let result = runtime.run_tool("target.resolve", &json!({"kind":"uia",
                    "query":{"windowHandleHash":hash,"automationId":automation_id}}));
                assert_eq!(result["ok"], true, "{result:?}");
                result["data"]["targetId"].as_str().unwrap().to_owned()
            };
            let viewer = resolve("ScrollStateViewer");
            let probe = resolve("ScrollStateProbe");
            let end = resolve("ScrollStateEnd");
            let probe_text = || {
                let result = runtime.run_tool("target.read", &json!({"targetId":probe,"includeValue":true,"evidenceLevel":"standard"}));
                assert_eq!(result["ok"], true, "{result:?}");
                result["data"]["values"][0]["text"].as_str().unwrap().to_owned()
            };
            assert_eq!(probe_text(), "start;scroll=False;focus=False;selection=False");
            let omitted = runtime.run_tool("target.read", &json!({"targetId":viewer}));
            assert_eq!(omitted["ok"], true, "{omitted:?}");
            assert_eq!(omitted["data"]["scrollObservation"], "not_requested");
            assert_eq!(omitted["data"]["scrollReadAttempted"], false);
            assert!(omitted["data"].get("scrollValues").is_none());
            let read = |percent: f64, at_end: bool| {
                let result = runtime.run_tool("target.read", &json!({"targetId":viewer,"includeScroll":true,"evidenceLevel":"standard"}));
                assert_eq!(result["ok"], true, "{result:?}");
                assert_eq!(result["data"]["scrollObservation"], "observed");
                assert_eq!(result["data"]["scrollReadAttempted"], true);
                assert_eq!(result["data"]["uiaReadIdentityMatched"], true);
                let sample = &result["data"]["scrollValues"][0];
                for axis in ["horizontal","vertical"] {
                    assert_eq!(sample[format!("{axis}Scrollable")], true);
                    assert!((sample[format!("{axis}Percent")].as_f64().unwrap() - percent).abs() < 0.000001, "{sample}");
                    assert_eq!(sample[format!("{axis}AtStart")], !at_end);
                    assert_eq!(sample[format!("{axis}AtEnd")], at_end);
                    let size = sample[format!("{axis}ViewSize")].as_f64().unwrap();
                    assert!(size > 0.0 && size < 100.0, "{sample}");
                }
                assert_eq!(result["evidence"]["dispatched"], false);
                assert!(result["evidence"].get("scrollValues").is_none());
                let summary = wcm_core::result::apply_evidence_level(result, None, None);
                assert_eq!(summary["summary"]["scrollValuesCount"], 1);
                let serialized = serde_json::to_string(&summary).unwrap();
                for key in ["horizontalPercent","verticalPercent","horizontalAtStart","verticalAtEnd"] { assert!(!serialized.contains(key)); }
            };
            read(0.0, false);
            if write_percent {
                let position_probe = resolve("ScrollPositionProbe");
                let read_axes = |expected_horizontal: f64, expected_vertical: f64| {
                    let deadline = Instant::now() + Duration::from_secs(5);
                    loop {
                        let sample = runtime.run_tool("target.read", &json!({"targetId":viewer,
                            "includeScroll":true,"evidenceLevel":"standard"}));
                        assert_eq!(sample["ok"], true, "{sample:?}");
                        let observed = &sample["data"]["scrollValues"][0];
                        let horizontal = observed["horizontalPercent"].as_f64().unwrap();
                        let vertical = observed["verticalPercent"].as_f64().unwrap();
                        let probe_sample = runtime.run_tool("target.read", &json!({"targetId":position_probe,
                            "includeValue":true,"evidenceLevel":"standard"}));
                        assert_eq!(probe_sample["ok"], true, "{probe_sample:?}");
                        let probe_value = probe_sample["data"]["values"][0]["text"].as_str().unwrap();
                        let independent: Vec<f64> = probe_value.split(';').map(|value| value.parse().unwrap()).collect();
                        assert_eq!(independent.len(), 2, "{probe_value}");
                        if (horizontal - expected_horizontal).abs() < 0.000001
                            && (vertical - expected_vertical).abs() < 0.000001
                            && (independent[0] - expected_horizontal).abs() < 0.000001
                            && (independent[1] - expected_vertical).abs() < 0.000001
                        {
                            assert_eq!(sample["data"]["uiaReadIdentityMatched"], true);
                            let state = probe_text();
                            assert!(state.ends_with(";focus=False;selection=False"), "After ({expected_horizontal}, {expected_vertical}): {state}");
                            break;
                        }
                        assert!(Instant::now() < deadline,
                            "Scroll position did not reach ({expected_horizontal}, {expected_vertical}): UIA {observed}; WPF {probe_value}");
                        thread::sleep(Duration::from_millis(20));
                    }
                };
                let set = |horizontal: Option<f64>, vertical: Option<f64>, already_matched: bool| {
                    let mut args = json!({"action":"setScrollPercent","targetId":viewer,
                        "executionMode":"semantic","evidenceLevel":"standard"});
                    if let Some(value) = horizontal { args["horizontalPercent"] = json!(value); }
                    if let Some(value) = vertical { args["verticalPercent"] = json!(value); }
                    let result = runtime.run_tool("action.interact", &args);
                    assert_eq!(result["ok"], true, "{result:?}");
                    assert_eq!(result["evidence"]["scrollPercentSetAcknowledged"], !already_matched, "{result:?}");
                    assert_eq!(result["evidence"]["scrollPercentAlreadyMatched"], already_matched, "{result:?}");
                    assert_eq!(result["evidence"]["dispatched"], !already_matched, "{result:?}");
                    assert_eq!(result["evidence"]["dispatchPrimitiveAttempts"], if already_matched { 0 } else { 1 });
                    assert_eq!(result["evidence"]["verified"], false);
                    if horizontal.is_none() { assert_eq!(result["evidence"]["horizontalScrollPercentMatched"], Value::Null); }
                    if vertical.is_none() { assert_eq!(result["evidence"]["verticalScrollPercentMatched"], Value::Null); }
                    if already_matched {
                        assert_eq!(result["evidence"]["scrollPercentMatched"], true);
                        assert_eq!(result["evidence"]["scrollPercentVerified"], false);
                    }
                    assert_eq!(result["evidence"]["fallbackAttempted"], false);
                    let serialized = serde_json::to_string(&result).unwrap();
                    for key in ["horizontalPercent","verticalPercent","scrollValues"] {
                        assert!(!serialized.contains(&format!("\"{key}\"")), "{result:?}");
                    }
                };
                set(Some(0.0), Some(0.0), true);
                read_axes(0.0, 0.0);
                set(Some(50.0), Some(50.0), false);
                read_axes(50.0, 50.0);
                set(None, Some(100.0), false);
                read_axes(50.0, 100.0);
                set(Some(0.0), None, false);
                read_axes(0.0, 100.0);
                set(None, Some(0.0), false);
                read_axes(0.0, 0.0);
                set(Some(100.0), Some(100.0), false);
                read_axes(100.0, 100.0);
                set(None, Some(100.0), true);
                read_axes(100.0, 100.0);
                let unsupported = runtime.run_tool("action.interact", &json!({"action":"setScrollPercent",
                    "targetId":end,"verticalPercent":0,"executionMode":"semantic"}));
                assert_eq!(unsupported["ok"], false, "{unsupported:?}");
                assert_eq!(unsupported["evidence"]["dispatched"], false);
                assert_eq!(unsupported["evidence"]["dispatchPrimitiveAttempts"], 0);
                let workflow = json!({"idempotencyKey":"owned-scroll-percent","steps":[
                    {"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":hash,"query":{"automationId":"ScrollStateViewer"}}},
                    {"tool":"action.interact","targetFromStep":0,"arguments":{"action":"setScrollPercent","horizontalPercent":75,"verticalPercent":25}}
                ]});
                let fresh = runtime.run_tool("workflow.run", &workflow);
                assert_eq!(fresh["ok"], true, "{fresh:?}");
                assert_eq!(fresh["evidence"]["stepsRun"], 2);
                read_axes(75.0, 25.0);
                let serialized = serde_json::to_string(&fresh).unwrap();
                for key in ["horizontalPercent","verticalPercent","scrollValues"] {
                    assert!(!serialized.contains(&format!("\"{key}\"")), "{fresh:?}");
                }
                set(Some(0.0), Some(0.0), false);
                read_axes(0.0, 0.0);
                let replay = runtime.run_tool("workflow.run", &workflow);
                assert_eq!(replay["ok"], true, "{replay:?}");
                assert_eq!(replay["data"]["replayed"], true);
                assert_eq!(replay["evidence"]["stepsRun"], 0);
                read_axes(0.0, 0.0);
                return;
            }
            let workflow = json!({"idempotencyKey":"owned-scroll-state","steps":[
                {"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":hash,"query":{"automationId":"ScrollStateViewer"}}},
                {"tool":"target.read","targetFromStep":0,"arguments":{"includeScroll":true}}
            ]});
            let fresh = runtime.run_tool("workflow.run", &workflow);
            assert_eq!(fresh["ok"], true, "{fresh:?}");
            assert_eq!(fresh["evidence"]["stepsRun"], 2);
            let samples = fresh["data"]["targetReads"]["1"]["scrollValues"].as_array().unwrap();
            assert_eq!(samples.len(), 1);
            assert_eq!(samples[0]["horizontalPercent"].as_f64(), Some(0.0));
            assert_eq!(samples[0]["verticalPercent"].as_f64(), Some(0.0));
            assert_eq!(samples[0]["verticalAtEnd"], false);
            let summary = wcm_core::result::apply_evidence_level(fresh.clone(), None, None);
            for section in [&fresh["evidence"], &json!(summary)] {
                let serialized = serde_json::to_string(section).unwrap();
                for key in ["scrollValues","horizontalPercent","verticalPercent","verticalAtEnd"] { assert!(!serialized.contains(&format!("\"{key}\""))); }
            }
            assert_eq!(probe_text(), "start;scroll=False;focus=False;selection=False");
            let moved = runtime.run_tool("action.interact", &json!({"targetId":end,"action":"click","executionMode":"semantic"}));
            assert_eq!(moved["ok"], true, "{moved:?}");
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let observed = probe_text();
                if observed == "end;scroll=False;focus=False;selection=False" { break; }
                assert!(Instant::now() < deadline, "Fixture did not reach end state: {observed}");
                thread::sleep(Duration::from_millis(20));
            }
            read(100.0, true);
            let replay = runtime.run_tool("workflow.run", &workflow);
            assert_eq!(replay["ok"], true, "{replay:?}");
            assert_eq!(replay["data"]["replayed"], true);
            assert_eq!(replay["evidence"]["stepsRun"], 0);
            let serialized = serde_json::to_string(&replay).unwrap();
            for key in ["scrollValues","horizontalPercent","verticalPercent","verticalAtEnd"] { assert!(!serialized.contains(&format!("\"{key}\""))); }
            assert!(replay["data"].get("targetReads").is_none());
            assert_eq!(replay["data"]["targetReadSummaries"]["1"]["readContentOmitted"], true);
            read(100.0, true);
            assert_eq!(probe_text(), "end;scroll=False;focus=False;selection=False");
        });
        let outcome = reader.join();
        desktop.close();
        let closed = session.close();
        let after = SessionEndpoint::capture();
        outcome.unwrap();
        assert_eq!(closed["data"]["processCleanupVerified"], true);
        assert_eq!(closed["data"]["workerCleanup"]["workerExitObserved"], true);
        assert_eq!(closed["data"]["workerCleanup"]["workerIoReleased"], true);
        assert_eq!(before.foreground.zip(after.foreground).map(|(a,b)| a == b), Some(true));
        assert_eq!(before.cursor.zip(after.cursor).map(|(a,b)| a == b), Some(true));
        if write_percent {
            println!("scroll-percent={}", json!({"scrollPercentCasesPassed":10,
                "scrollPercentIndependentWpfReadback":true,"scrollPercentOmittedAxisPreserved":true,
                "scrollPercentWorkflowReplaySkippedDispatch":true,"focusPreserved":true,"selectionPreserved":true,
                "cleanupVerified":true,"foregroundPreserved":true,"cursorPreserved":true}));
        } else {
            println!("scroll-state={}", json!({"scrollStateCasesPassed":3,"scrollStateReplaySkippedRead":true,
                "scrollPreserved":true,"focusPreserved":true,"selectionPreserved":true,
                "cleanupVerified":true,"foregroundPreserved":true,"cursorPreserved":true}));
        }
    }

    pub(super) fn scroll_into_view_fixture() {
        // Keep every item realized so the offscreen target can be resolved before
        // scrolling. WPF supplies ScrollItemPattern; no custom provider is used.
        let script = r#"
$ErrorActionPreference = 'Stop'
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class ScrollDesktop {
    [DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();
    [DllImport("user32.dll")] public static extern IntPtr GetThreadDesktop(uint id);
    [DllImport("user32.dll")] public static extern bool GetUserObjectInformationW(IntPtr h, int index, out int value, uint size, IntPtr needed);
}
'@
$desk = [ScrollDesktop]::GetThreadDesktop([ScrollDesktop]::GetCurrentThreadId())
$inputDesktop = 1
if ($desk -eq [IntPtr]::Zero -or -not [ScrollDesktop]::GetUserObjectInformationW($desk, 6, [ref]$inputDesktop, 4, [IntPtr]::Zero) -or $inputDesktop -ne 0) {
    throw 'Scroll fixture requires a non-input desktop.'
}
Add-Type -AssemblyName PresentationFramework
$window = [System.Windows.Window]::new()
$window.Title = 'Wcm scroll fixture preparing'
$window.Width = 360; $window.Height = 220
$window.ShowActivated = $false
$panel = [System.Windows.Controls.StackPanel]::new()
$list = [System.Windows.Controls.ListBox]::new()
$list.Height = 100
$list.SelectionMode = [System.Windows.Controls.SelectionMode]::Single
[System.Windows.Controls.VirtualizingStackPanel]::SetIsVirtualizing($list, $false)
[System.Windows.Controls.ScrollViewer]::SetCanContentScroll($list, $false)
[System.Windows.Controls.ScrollViewer]::SetVerticalScrollBarVisibility($list, [System.Windows.Controls.ScrollBarVisibility]::Auto)
$itemsPanel = [System.Windows.Controls.ItemsPanelTemplate]::new()
$itemsPanel.VisualTree = [System.Windows.FrameworkElementFactory]::new([System.Windows.Controls.StackPanel])
$list.ItemsPanel = $itemsPanel
foreach ($index in 0..29) {
    $item = [System.Windows.Controls.ListBoxItem]::new()
    $item.Content = 'Owned scroll item {0:D2}' -f $index
    $item.Height = 28
    [System.Windows.Automation.AutomationProperties]::SetAutomationId($item, ('ScrollItem{0:D2}' -f $index))
    [void]$list.Items.Add($item)
}
$list.SelectedIndex = 0
[void]$panel.Children.Add($list)
$unsupported = [System.Windows.Controls.TextBox]::new()
$unsupported.Text = 'Not a scroll item'
$unsupported.IsReadOnly = $true
[System.Windows.Automation.AutomationProperties]::SetAutomationId($unsupported, 'ScrollUnsupported')
[void]$panel.Children.Add($unsupported)
$window.Content = $panel
$window.Add_ContentRendered({
    $window.UpdateLayout()
    $window.Title = 'Wcm owned worker fixture ready'
})
[void]$window.ShowDialog()
"#;
        let encoded = STANDARD.encode(script.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>());
        let powershell = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|directory| directory.join("pwsh.exe"))
            .find(|path| path.is_file()).expect("Scroll fixture requires PowerShell 7 with WPF on PATH");
        let before = SessionEndpoint::capture();
        let OwnedFixture { runtime, id, hash, desktop, .. } = start_owned_fixture_executable(
            &powershell, &["-NoProfile", "-NonInteractive", "-STA", "-EncodedCommand", &encoded], Duration::from_secs(15), 1024);
        let session = owned_session_guard(&runtime, &id);
        let raw_desktop = desktop.0.0 as isize;
        let reader = thread::spawn(move || {
            let desk = HDESK(raw_desktop as *mut _);
            unsafe { SetThreadDesktop(desk) }.unwrap();
            assert_eq!(unsafe { GetThreadDesktop(GetCurrentThreadId()) }.unwrap(), desk);
            let mut env = RuntimeEnv::new();
            env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into());
            env.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT".into(), "0".into());
            let runtime = Runtime::new(env);
            let resolve = |automation_id: &str| {
                let result = runtime.run_tool("target.resolve", &json!({
                    "kind":"uia", "query":{"windowHandleHash":hash,"automationId":automation_id}
                }));
                assert_eq!(result["ok"], true, "{result:?}");
                result["data"]["targetId"].as_str().unwrap().to_owned()
            };
            let selected = resolve("ScrollItem00");
            let target = resolve("ScrollItem25");
            let unsupported = resolve("ScrollUnsupported");
            let read = |id: &str| {
                let result = runtime.run_tool("target.read", &json!({"targetId":id}));
                assert_eq!(result["ok"], true, "{result:?}");
                assert_eq!(result["data"]["uiaReadIdentityMatched"], true);
                result
            };
            assert_eq!(read(&target)["data"]["isOffscreen"], true);
            let assert_selection_unchanged = || {
                assert_eq!(read(&selected)["data"]["isSelected"], true);
                assert_eq!(read(&target)["data"]["isSelected"], false);
            };
            assert_selection_unchanged();
            let mut cases = 0;
            for mode in ["semantic", "auto"] {
                let result = runtime.run_tool("action.interact", &json!({
                    "action":"scrollIntoView","targetId":target,"executionMode":mode
                }));
                assert_eq!(result["ok"], true, "{result:?}");
                let data = &result["data"];
                assert_eq!(data["dispatched"], true, "{result:?}");
                assert_eq!(data["dispatchPrimitiveAttempts"], 1, "{result:?}");
                assert_eq!(data["dispatchPrimitiveAcknowledgements"], 1, "{result:?}");
                assert_eq!(data["lastDispatchPrimitive"], "ScrollItemPattern.ScrollIntoView");
                assert_eq!(data["scrollIntoViewAcknowledged"], true);
                assert_eq!(data["targetIdentityMatched"], true);
                assert_eq!(data["intrusiveFallbackRequired"], false);
                let deadline = Instant::now() + Duration::from_secs(2);
                loop {
                    let state = read(&target);
                    if state["data"]["isOffscreen"] == false { break; }
                    assert!(Instant::now() < deadline, "Scrolled item remained offscreen: {state:?}");
                    thread::sleep(Duration::from_millis(20));
                }
                assert_selection_unchanged();
                cases += 1;
            }
            let rejected = runtime.run_tool("action.interact", &json!({
                "action":"scrollIntoView","targetId":unsupported,"executionMode":"semantic"
            }));
            assert_eq!(rejected["ok"], false, "{rejected:?}");
            assert_eq!(rejected["error"]["code"], "intrusive_fallback_required");
            let evidence = &rejected["evidence"];
            assert_eq!(evidence["dispatched"], false, "{rejected:?}");
            assert_eq!(evidence["dispatchPrimitiveAttempts"], 0, "{rejected:?}");
            assert_eq!(evidence["dispatchPrimitiveAcknowledgements"], 0, "{rejected:?}");
            assert_eq!(evidence["fallbackAttempted"], false);
            assert_selection_unchanged();
            assert_eq!(read(&target)["data"]["isOffscreen"], false);
            let workflow = json!({"evidenceLevel":"standard","idempotencyKey":"owned-scroll-workflow","steps":[
                {"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":hash,"query":{"automationId":"ScrollItem00"}}},
                {"tool":"target.read","targetFromStep":0},
                {"tool":"action.interact","targetFromStep":0,"arguments":{"action":"scrollIntoView","executionMode":"semantic"}},
                {"tool":"target.read","targetFromStep":0}
            ]});
            let result = runtime.run_tool("workflow.run", &workflow);
            assert_eq!(result["ok"], true, "{result:?}");
            assert_eq!(result["data"]["stepsRun"], 4);
            let receipts = &result["evidence"]["stepReceipts"];
            assert_eq!(receipts["0"]["targetBindingSatisfied"], true);
            assert_eq!(receipts["1"]["result"]["evidence"]["isOffscreen"], true);
            assert_eq!(receipts["3"]["result"]["evidence"]["isOffscreen"], false);
            let action = &receipts["2"]["result"]["evidence"];
            assert_eq!(action["dispatched"], true);
            assert_eq!(action["dispatchPrimitiveAttempts"], 1);
            assert_eq!(action["dispatchPrimitiveAcknowledgements"], 1);
            assert_eq!(action["lastDispatchPrimitive"], "ScrollItemPattern.ScrollIntoView");
            for index in ["1","2","3"] {
                assert_eq!(receipts[index]["targetFromStep"], 0);
            }
            let replay = runtime.run_tool("workflow.run", &workflow);
            assert_eq!(replay["ok"], true, "{replay:?}");
            assert_eq!(replay["data"]["replayed"], true);
            assert_eq!(replay["evidence"]["stepsRun"], 0);
            assert_eq!(read(&selected)["data"]["isOffscreen"], false);
            assert_selection_unchanged();
            cases + 2
        });
        let outcome = reader.join();
        desktop.close();
        let closed = session.close();
        let after = SessionEndpoint::capture();
        let cases = outcome.unwrap();
        assert_eq!(closed["data"]["processCleanupVerified"], true);
        assert_eq!(closed["data"]["workerCleanup"]["workerExitObserved"], true);
        assert_eq!(closed["data"]["workerCleanup"]["workerIoReleased"], true);
        assert_eq!(before.foreground.zip(after.foreground).map(|(a,b)| a == b), Some(true));
        assert_eq!(before.cursor.zip(after.cursor).map(|(a,b)| a == b), Some(true));
        println!("scroll-into-view={}", json!({"scrollIntoViewCasesPassed":cases,
            "cleanupVerified":true, "selectionPreserved":true,
            "foregroundPreserved":true, "cursorPreserved":true,
            "workflowTargetBindingVerified":true, "workflowReplaySkippedDispatch":true}));
    }

    pub(super) fn subtree_list_fixture() {
        // Real WPF GroupBox peers expose separately identified subtrees. Keep
        // duplicate labels inside both groups and outside either scope so a
        // whole-window or same-name-peer fallback cannot satisfy these checks.
        let script = r#"
$ErrorActionPreference = 'Stop'
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class SubtreeDesktop {
    [DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();
    [DllImport("user32.dll")] public static extern IntPtr GetThreadDesktop(uint id);
    [DllImport("user32.dll")] public static extern bool GetUserObjectInformationW(IntPtr h, int index, out int value, uint size, IntPtr needed);
}
'@
$desk = [SubtreeDesktop]::GetThreadDesktop([SubtreeDesktop]::GetCurrentThreadId())
$inputDesktop = 1
if ($desk -eq [IntPtr]::Zero -or -not [SubtreeDesktop]::GetUserObjectInformationW($desk, 6, [ref]$inputDesktop, 4, [IntPtr]::Zero) -or $inputDesktop -ne 0) {
    throw 'Subtree fixture requires a non-input desktop.'
}
Add-Type -AssemblyName PresentationFramework
$window = [System.Windows.Window]::new()
$window.Title = 'Wcm subtree fixture preparing'
$window.Width = 420; $window.Height = 560
$window.ShowActivated = $false
$script:panel = [System.Windows.Controls.StackPanel]::new()
function New-Scope {
    param([string]$prefix)
    $group = [System.Windows.Controls.GroupBox]::new()
    $group.Header = 'Discovery scope'
    [System.Windows.Automation.AutomationProperties]::SetName($group, 'Discovery scope')
    [System.Windows.Automation.AutomationProperties]::SetAutomationId($group, ('Scope' + $prefix))
    $content = [System.Windows.Controls.StackPanel]::new()
    foreach ($suffix in @('00','Disabled','Skip','01','02')) {
        $button = [System.Windows.Controls.Button]::new()
        $button.Content = if ($suffix -eq 'Skip') { 'Not a matching descendant' } else { 'Shared descendant' }
        $button.IsEnabled = $suffix -ne 'Disabled'
        [System.Windows.Automation.AutomationProperties]::SetAutomationId($button, ($prefix + $suffix))
        [void]$content.Children.Add($button)
    }
    $group.Content = $content
    return $group
}
$script:rootA = New-Scope 'A'
$rootB = New-Scope 'B'
[void]$script:panel.Children.Add($script:rootA)
[void]$script:panel.Children.Add($rootB)
$outside = [System.Windows.Controls.Button]::new()
$outside.Content = 'Shared descendant'
[System.Windows.Automation.AutomationProperties]::SetAutomationId($outside, 'Outside')
[void]$script:panel.Children.Add($outside)
$replace = [System.Windows.Controls.Button]::new()
$replace.Content = 'Replace scope'
[System.Windows.Automation.AutomationProperties]::SetAutomationId($replace, 'ReplaceScope')
[void]$script:panel.Children.Add($replace)
$rename = [System.Windows.Controls.Button]::new()
$rename.Content = 'Rename scope'
[System.Windows.Automation.AutomationProperties]::SetAutomationId($rename, 'RenameScope')
[void]$script:panel.Children.Add($rename)
$script:probe = [System.Windows.Controls.TextBox]::new()
$script:probe.IsReadOnly = $true
[System.Windows.Automation.AutomationProperties]::SetAutomationId($script:probe, 'SubtreeProbe')
[void]$script:panel.Children.Add($script:probe)
$script:replaced = $false
$script:renamed = $false
$script:focusChanged = $false
function script:Update-SubtreeProbe {
    $script:probe.Text = 'replaced={0};focusChanged={1}' -f $script:replaced, $script:focusChanged
    if ($script:renamed) { $script:probe.Text += ';renamed=True' }
}
$replace.Add_Click({
    # Retain the detached original so the replacement cannot reuse its peer.
    $script:retiredRoot = $script:rootA
    $index = $script:panel.Children.IndexOf($script:rootA)
    if ($index -lt 0) { throw 'Original scope is not attached.' }
    $script:panel.Children.RemoveAt($index)
    $script:rootA = New-Scope 'A'
    $script:panel.Children.Insert($index, $script:rootA)
    $window.UpdateLayout()
    $script:replaced = $true
    Update-SubtreeProbe
})
$rename.Add_Click({
    [System.Windows.Automation.AutomationProperties]::SetName($script:rootA, 'Renamed discovery scope')
    $window.UpdateLayout()
    $script:renamed = $true
    Update-SubtreeProbe
})
$window.Content = $script:panel
$window.Add_ContentRendered({
    $window.UpdateLayout()
    $script:initialFocus = [System.Windows.Input.Keyboard]::FocusedElement
    $window.Add_GotKeyboardFocus({
        if (-not [object]::ReferenceEquals([System.Windows.Input.Keyboard]::FocusedElement, $script:initialFocus)) {
            $script:focusChanged = $true; Update-SubtreeProbe
        }
    })
    $window.Add_LostKeyboardFocus({
        if (-not [object]::ReferenceEquals([System.Windows.Input.Keyboard]::FocusedElement, $script:initialFocus)) {
            $script:focusChanged = $true; Update-SubtreeProbe
        }
    })
    Update-SubtreeProbe
    $window.Title = 'Wcm owned worker fixture ready'
})
[void]$window.ShowDialog()
"#;
        let script = script.lines().map(str::trim_start).collect::<Vec<_>>().join("\n");
        let encoded = STANDARD.encode(script.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>());
        let powershell = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|directory| directory.join("pwsh.exe"))
            .find(|path| path.is_file()).expect("Subtree fixture requires PowerShell 7 with WPF on PATH");
        let arguments = ["-NoProfile", "-NonInteractive", "-STA", "-EncodedCommand", &encoded];
        let launch_units = powershell.to_string_lossy().encode_utf16().count()
            + arguments.iter().map(|argument| argument.encode_utf16().count() * 2 + 3).sum::<usize>();
        assert!(launch_units < 30_000, "Subtree fixture exceeds launch argument budget: {launch_units}");
        let before = SessionEndpoint::capture();
        let OwnedFixture { runtime, id, hash, desktop, .. } = start_owned_fixture_executable(
            &powershell, &arguments, Duration::from_secs(15), 1024);
        let session = owned_session_guard(&runtime, &id);
        let raw_desktop = desktop.0.0 as isize;
        let reader = thread::spawn(move || {
            let desk = HDESK(raw_desktop as *mut _);
            unsafe { SetThreadDesktop(desk) }.unwrap();
            assert_eq!(unsafe { GetThreadDesktop(GetCurrentThreadId()) }.unwrap(), desk);
            let mut env = RuntimeEnv::new();
            env.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT".into(), "0".into());
            env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into());
            let runtime = Runtime::new(env);
            let resolve = |automation_id: &str| {
                let result = runtime.run_tool("target.resolve", &json!({
                    "kind":"uia","timeoutMs":5000,"query":{"windowHandleHash":hash,"automationId":automation_id}
                }));
                assert_eq!(result["ok"], true, "{result:?}");
                result["data"]["targetId"].as_str().unwrap().to_owned()
            };
            let resolve_root = |automation_id: &str| {
                let result = runtime.run_tool("target.resolve", &json!({
                    "kind":"uia","timeoutMs":5000,"query":{"windowHandleHash":hash,
                        "automationId":automation_id,"nameExact":"Discovery scope"}
                }));
                assert_eq!(result["ok"], true, "{result:?}");
                result["data"]["targetId"].as_str().unwrap().to_owned()
            };
            // Exclude unrelated WPF chrome (which has no runtime ID) before
            // identity checks, so replacement establishes absence, not unknown.
            let root_a = resolve_root("ScopeA");
            let root_b = resolve_root("ScopeB");
            let probe = resolve("SubtreeProbe");
            let replacement = resolve("ReplaceScope");
            let cached_a = runtime.get_target(&root_a).unwrap();
            let cached_b = runtime.get_target(&root_b).unwrap();
            let root_runtime_id = cached_a["runtimeIdHash"].clone();
            let probe_text = || {
                let result = runtime.run_tool("target.read", &json!({
                    "targetId":probe,"includeValue":true,"evidenceLevel":"standard"
                }));
                assert_eq!(result["ok"], true, "{result:?}");
                result["data"]["values"][0]["text"].as_str().unwrap().to_owned()
            };
            let list = |mut args: Value| {
                args["timeoutMs"] = json!(5000);
                let result = runtime.run_tool("target.list", &args);
                assert_eq!(result["ok"], true, "{result:?}");
                assert_eq!(result["evidence"]["targetStored"], false);
                assert_eq!(result["evidence"]["dispatched"], false);
                result
            };
            let ids = |result: &serde_json::Map<String, Value>| {
                result["data"]["controls"].as_array().unwrap().iter()
                    .filter_map(|row| row["automationId"].as_str().map(str::to_owned))
                    .collect::<Vec<_>>()
            };
            assert_eq!(probe_text(), "replaced=False;focusChanged=False");
            let all = list(json!({"rootTargetId":root_a,"limit":50}));
            assert_eq!(all["data"]["rootTargetId"], root_a);
            assert_eq!(all["data"]["searchComplete"], true);
            for row in all["data"]["controls"].as_array().unwrap() {
                assert_ne!(row["runtimeIdHash"], root_runtime_id, "Root must not be returned: {row}");
                assert_ne!(row["automationId"], "ScopeA");
            }
            let enabled_a = list(json!({"rootTargetId":root_a,"controlType":"Button",
                "nameExact":"Shared descendant","isEnabled":true,"limit":50}));
            assert_eq!(ids(&enabled_a), ["A00","A01","A02"]);
            let enabled_b = list(json!({"rootTargetId":root_b,"controlType":"Button",
                "nameExact":"Shared descendant","isEnabled":true,"limit":50}));
            assert_eq!(ids(&enabled_b), ["B00","B01","B02"]);
            let page = list(json!({"rootTargetId":root_a,"controlType":"Button",
                "nameExact":"Shared descendant","isEnabled":true,"offset":1,"limit":1}));
            assert_eq!(ids(&page), ["A01"]);
            assert_eq!(page["data"]["truncationReason"], "result_limit");
            assert_eq!(page["data"]["nextOffset"], 2);
            let last = list(json!({"rootTargetId":root_a,"controlType":"Button",
                "nameExact":"Shared descendant","isEnabled":true,"offset":2,"limit":1}));
            assert_eq!(ids(&last), ["A02"]);
            assert_eq!(last["data"]["searchComplete"], true);
            assert!(last["data"].get("nextOffset").is_none());
            let window = list(json!({"windowHandleHash":hash,"controlType":"Button",
                "nameExact":"Shared descendant","isEnabled":true,"limit":50}));
            let mut whole_ids = ids(&window);
            whole_ids.sort();
            assert_eq!(whole_ids, ["A00","A01","A02","B00","B01","B02","Outside"]);
            let workflow = |scope: &str| json!({
                "idempotencyKey":format!("owned-subtree-{scope}"),
                "steps":[
                    {"tool":"target.resolve","arguments":{"kind":"uia","timeoutMs":5000,
                        "query":{"windowHandleHash":hash,"automationId":scope,"nameExact":"Discovery scope"}}},
                    {"tool":"target.list","targetFromStep":0,"arguments":{
                        "controlType":"Button","nameExact":"Shared descendant","isEnabled":true,
                        "limit":50,"timeoutMs":5000}},
                    {"tool":"target.list","targetFromStep":0,"arguments":{
                        "controlType":"Button","nameExact":"Shared descendant","isEnabled":true,
                        "offset":1,"limit":1,"timeoutMs":5000}}
                ]
            });
            let workflow_a = workflow("ScopeA");
            let workflow_b = workflow("ScopeB");
            for (workflow, expected) in [
                (&workflow_a, ["A00","A01","A02"]),
                (&workflow_b, ["B00","B01","B02"]),
            ] {
                let fresh = runtime.run_tool("workflow.run", workflow);
                assert_eq!(fresh["ok"], true, "{fresh:?}");
                assert_eq!(fresh["data"]["stepsRun"], 3);
                let root = &fresh["data"]["targetIds"]["0"];
                assert!(root.is_string(), "{fresh:?}");
                let receipts = &fresh["evidence"]["stepReceipts"];
                assert_eq!(receipts["0"]["targetBindingSatisfied"], true);
                for (step, expected_ids) in [("1", expected.to_vec()), ("2", vec![expected[1]])] {
                    let page = &fresh["data"]["controlLists"][step];
                    assert_eq!(&page["rootTargetId"], root);
                    let actual = page["controls"].as_array().unwrap().iter()
                        .map(|row| row["automationId"].as_str().unwrap()).collect::<Vec<_>>();
                    assert_eq!(actual, expected_ids, "{page:?}");
                    assert_eq!(receipts[step]["targetFromStep"], 0);
                    assert_eq!(receipts[step]["result"]["evidence"]["dispatched"], false);
                    assert_eq!(receipts[step]["result"]["evidence"]["targetStored"], false);
                }
                assert_eq!(fresh["data"]["controlLists"]["1"]["searchComplete"], true);
                assert_eq!(fresh["data"]["controlLists"]["2"]["nextOffset"], 2);
            }
            assert_eq!(runtime.get_target(&root_a), Some(cached_a.clone()));
            assert_eq!(runtime.get_target(&root_b), Some(cached_b.clone()));
            assert_eq!(probe_text(), "replaced=False;focusChanged=False");
            // Input-desktop foreground/cursor are sampled by the owning thread
            // around this entire fixture, not the non-input-desktop UIA reader.
            // The WPF probe separately checks fixture focus throughout.
            // Invoke only the explicit fixture control, outside either list root.
            let replaced = runtime.run_tool("action.interact", &json!({
                "action":"click","targetId":replacement,"executionMode":"semantic"
            }));
            assert_eq!(replaced["ok"], true, "{replaced:?}");
            let ready = runtime.run_tool("observe.waitFor", &json!({
                "condition":"uia_value_equals","query":{"windowHandleHash":hash,"automationId":"SubtreeProbe"},
                "expectedValue":"replaced=True;focusChanged=False","timeoutMs":5000,"intervalMs":50
            }));
            assert_eq!(ready["ok"], true, "{ready:?}");
            let replay = runtime.run_tool("workflow.run", &workflow_a);
            assert_eq!(replay["ok"], true, "{replay:?}");
            assert_eq!(replay["data"]["replayed"], true);
            assert_eq!(replay["evidence"]["stepsRun"], 0);
            assert!(replay["data"].get("controlLists").is_none());
            for step in ["1", "2"] {
                assert_eq!(replay["data"]["controlListSummaries"][step]["controlsOmitted"], true);
            }
            let replay_text = serde_json::to_string(&replay).unwrap();
            for omitted in ["Shared descendant", "A00", "A01", "A02"] {
                assert!(!replay_text.contains(omitted), "Replay must omit control rows: {replay:?}");
            }
            assert_eq!(probe_text(), "replaced=True;focusChanged=False");
            let stale = runtime.run_tool("target.list", &json!({
                "rootTargetId":root_a,"controlType":"Button","timeoutMs":5000
            }));
            assert_eq!(stale["ok"], false, "{stale:?}");
            assert_eq!(stale["error"]["code"], "stale_target", "{stale:?}");
            assert_eq!(stale["evidence"]["dispatched"], false);
            assert!(stale.get("data").and_then(|data| data.get("controls")).is_none());
            assert_eq!(runtime.get_target(&root_a), Some(cached_a));
            assert_eq!(runtime.get_target(&root_b), Some(cached_b));
            let current_a = resolve_root("ScopeA");
            assert_ne!(current_a, root_a, "Replacement must have a different runtime identity");
            let fresh = list(json!({"rootTargetId":current_a,"controlType":"Button",
                "nameExact":"Shared descendant","isEnabled":true,"limit":50}));
            assert_eq!(ids(&fresh), ["A00","A01","A02"]);
            assert_eq!(probe_text(), "replaced=True;focusChanged=False");
            let resolve_exact = |name: &str| {
                let result = runtime.run_tool("target.resolve", &json!({
                    "kind":"uia","timeoutMs":5000,"query":{"windowHandleHash":hash,
                        "automationId":"ScopeA","nameExact":name}
                }));
                assert_eq!(result["ok"], true, "{result:?}");
                result["data"]["targetId"].as_str().unwrap().to_owned()
            };
            let exact_root = resolve_exact("Discovery scope");
            let cached_exact = runtime.get_target(&exact_root).unwrap();
            assert_eq!(cached_exact["nameMatch"], "exact");
            assert_eq!(cached_exact["runtimeIdHash"], runtime.get_target(&current_a).unwrap()["runtimeIdHash"]);
            let exact_page = list(json!({"rootTargetId":exact_root,"controlType":"Button",
                "nameExact":"Shared descendant","isEnabled":true,"limit":50}));
            assert_eq!(ids(&exact_page), ["A00","A01","A02"]);
            let rename_control = resolve("RenameScope");
            let renamed = runtime.run_tool("action.interact", &json!({
                "action":"click","targetId":rename_control,"executionMode":"semantic"
            }));
            assert_eq!(renamed["ok"], true, "{renamed:?}");
            let rename_ready = runtime.run_tool("observe.waitFor", &json!({
                "condition":"uia_value_equals","query":{"windowHandleHash":hash,"automationId":"SubtreeProbe"},
                "expectedValue":"replaced=True;focusChanged=False;renamed=True","timeoutMs":5000,"intervalMs":50
            }));
            assert_eq!(rename_ready["ok"], true, "{rename_ready:?}");
            let stale_name = runtime.run_tool("target.list", &json!({
                "rootTargetId":exact_root,"controlType":"Button","timeoutMs":5000
            }));
            assert_eq!(stale_name["ok"], false, "{stale_name:?}");
            assert_eq!(stale_name["error"]["code"], "stale_target");
            assert_eq!(stale_name["evidence"]["dispatched"], false);
            assert!(stale_name.get("data").and_then(|data| data.get("controls")).is_none());
            assert_eq!(runtime.get_target(&exact_root), Some(cached_exact.clone()));
            let renamed_root = resolve_exact("Renamed discovery scope");
            assert_eq!(runtime.get_target(&renamed_root).unwrap()["runtimeIdHash"], cached_exact["runtimeIdHash"],
                "Renaming the same GroupBox must not replace its runtime identity");
            let renamed_page = list(json!({"rootTargetId":renamed_root,"controlType":"Button",
                "nameExact":"Shared descendant","isEnabled":true,"limit":50}));
            assert_eq!(ids(&renamed_page), ["A00","A01","A02"]);
            assert_eq!(probe_text(), "replaced=True;focusChanged=False;renamed=True");
        });
        let outcome = reader.join();
        desktop.close();
        let closed = session.close();
        let after = SessionEndpoint::capture();
        outcome.unwrap();
        assert_eq!(closed["data"]["processCleanupVerified"], true);
        assert_eq!(closed["data"]["workerCleanup"]["workerExitObserved"], true);
        assert_eq!(closed["data"]["workerCleanup"]["workerIoReleased"], true);
        assert_eq!(before.foreground.zip(after.foreground).map(|(a,b)| a == b), Some(true));
        assert_eq!(before.cursor.zip(after.cursor).map(|(a,b)| a == b), Some(true));
        println!("subtree-list={}", json!({"subtreeIsolationVerified":true,"rootExcluded":true,
            "filterBeforeOffsetVerified":true,"windowListPreserved":true,"cachedRootsPreserved":true,
            "replacedRootRejected":true,"sameNamePeerFallbackRejected":true,"focusPreserved":true,
            "renamedExactRootRejected":true,"renamePreservedRuntimeIdentity":true,
            "workflowRootBindingVerified":true,"workflowPaginationVerified":true,
            "workflowReplayAfterReplacementVerified":true,
            "foregroundPreserved":true,"cursorPreserved":true,"cleanupVerified":true}));
    }

    pub(super) fn value_readback_fixture() {
        let before = SessionEndpoint::capture();
        let OwnedFixture { runtime, id, hash, desktop, fixture_pid, hwnd, .. } = start_owned_fixture();
        let found = good(&runtime, json!({
            "action":"find", "sessionId":id, "windowHandleHash":hash,
            "selectors":{"controlType":"Edit","automationId":EDIT_ID.to_string()}
        }));
        let runtime_id = found["data"]["workerResult"]["target"]["runtimeIdHash"].as_str().unwrap();
        assert!(!runtime_id.is_empty());
        assert_eq!(desktop.text(hwnd, fixture_pid, EDIT_ID), EDIT_INITIAL);
        let mut results = Vec::new();
        for (text, changed) in [(EDIT_VALUE, true), (EDIT_VALUE, false), ("", true)] {
            let result = call(&runtime, json!({
                "action":"interact", "sessionId":id, "windowHandleHash":hash,
                "operation":"setValue", "text":text,
                "selectors":{"controlType":"Edit", "automationId":EDIT_ID.to_string(), "runtimeIdHash":runtime_id}
            }));
            let observed = desktop.text(hwnd, fixture_pid, EDIT_ID) == text;
            println!("value-receipt={} independentMatch={observed}", semantic_evidence(&result));
            let success = result["ok"] == json!(true);
            results.push((result, changed, observed));
            if !success { break; }
        }
        let endpoints = close_semantic_fixture(&runtime, &id, desktop, before);
        for (result, changed, observed) in results {
            assert_eq!(result["ok"], json!(true), "{}", result["error"]["code"]);
            assert!(observed);
            for section in ["data", "evidence"] {
                let receipt = &result[section];
                assert_eq!(receipt["workerNativeRoute"], json!("uia-semantic"));
                assert_eq!(receipt["dispatched"], json!(true));
                assert_eq!(receipt["dispatchPrimitiveAttempts"], json!(1));
                assert_eq!(receipt["valueChangeObserved"], json!(changed));
                assert_eq!(receipt["expectedValueObserved"], json!(true));
                assert_eq!(receipt["valueVerified"], json!(true));
                assert_eq!(receipt["verified"], json!(false));
                assert_eq!(receipt["postDispatchWindowIdentityVerified"], json!(true));
            }
        }
        assert_eq!(endpoints, (Some(true), Some(true)));
    }

    pub(super) fn set_toggle_state_fixture() {
        let before = SessionEndpoint::capture();
        let OwnedFixture { runtime, id, hash, desktop, fixture_pid, hwnd, .. } =
            start_owned_fixture_with_args(&["--owned-control-fixture", "--checkbox"]);
        let session = owned_session_guard(&runtime, &id);
        let raw_desktop = desktop.0.0 as isize;
        let raw_checkbox = desktop.child(hwnd, fixture_pid, CHECKBOX_ID).0 as isize;
        let reader = thread::spawn(move || {
            let desk = HDESK(raw_desktop as *mut _);
            unsafe { SetThreadDesktop(desk) }.unwrap();
            assert_eq!(unsafe { GetThreadDesktop(GetCurrentThreadId()) }.unwrap(), desk);
            let mut env = RuntimeEnv::new();
            env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into());
            env.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT".into(), "0".into());
            let runtime = Runtime::new(env);
            let found = runtime.run_tool("target.resolve", &json!({"kind":"uia","windowHandleHash":hash,
                "query":{"controlType":"CheckBox","automationId":CHECKBOX_ID.to_string()}}));
            assert_eq!(found["ok"], true, "{found:?}");
            let target = found["data"]["targetId"].as_str().unwrap();
            let checkbox = HWND(raw_checkbox as *mut _);
            // Independent BM_GETCHECK reads the fixture state without invoking
            // the UIA observation path. The controller retains the desktop.
            let state = || read_message(checkbox, BM_GETCHECK, WPARAM(0), LPARAM(0));
            assert_eq!(state(), 0);
            for (requested, dispatch, expected) in [("off",false,0), ("on",true,1), ("on",false,1), ("off",true,0)] {
                let action_before = SessionEndpoint::capture();
                let result = runtime.run_tool("action.interact", &json!({"action":"setToggleState",
                    "targetId":target,"toggleState":requested,"executionMode":"semantic","evidenceLevel":"standard"}));
                let action_after = SessionEndpoint::capture();
                assert_eq!(result["ok"], true, "{result:?}");
                assert_eq!(state(), expected);
                for section in ["data","evidence"] {
                    let receipt = &result[section];
                    assert_eq!(receipt["dispatchPrimitiveAttempts"], usize::from(dispatch));
                    assert_eq!(receipt["dispatched"], dispatch);
                    assert_eq!(receipt["toggleSetAcknowledged"], dispatch);
                    assert_eq!(receipt["toggleStateVerified"], dispatch, "section={section} requested={requested} result={result:?}");
                    let samples = receipt["toggleReadbackSamples"].as_u64().unwrap();
                    assert!((1..=26).contains(&samples), "{result:?}");
                    if !dispatch { assert_eq!(samples, 1); }
                    assert_eq!(receipt["toggleReadbackMaxSamples"], 26);
                    assert_eq!(receipt["toggleReadbackBudgetMs"], 250);
                    assert_eq!(receipt["toggleAlreadySatisfied"], !dispatch);
                    assert_eq!(receipt["toggleStateAfter"], requested);
                    assert_eq!(receipt["targetIdentityMatched"], true, "section={section} requested={requested} result={result:?}");
                    assert_eq!(receipt["verified"], false);
                    // The reader is attached to the private desktop, where the
                    // input desktop's foreground/cursor may be unavailable.
                    // Require explicit, truthful samples instead of treating
                    // unknown as preserved. The controller below independently
                    // requires unchanged input-desktop endpoints for the fixture.
                    for (key, observed) in [
                        ("foregroundPreserved", action_before.foreground.zip(action_after.foreground).map(|(a,b)| a == b)),
                        ("cursorPreserved", action_before.cursor.zip(action_after.cursor).map(|(a,b)| a == b)),
                    ] {
                        assert_eq!(receipt.get(key), Some(&json!(observed)),
                            "section={section} requested={requested} field={key} result={result:?}");
                    }
                }
            }
            let workflow = json!({"idempotencyKey":"owned-set-toggle-state","steps":[
                {"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":hash,"query":{"automationId":CHECKBOX_ID.to_string()}}},
                {"tool":"action.interact","targetFromStep":0,"arguments":{"action":"setToggleState","toggleState":"on"}}
            ]});
            let fresh = runtime.run_tool("workflow.run", &workflow);
            assert_eq!(fresh["ok"], true, "{fresh:?}");
            assert_eq!(state(), 1);
            let changed = runtime.run_tool("action.interact", &json!({"action":"setToggleState","targetId":target,"toggleState":"off"}));
            assert_eq!(changed["ok"], true, "{changed:?}");
            assert_eq!(state(), 0);
            let replay = runtime.run_tool("workflow.run", &workflow);
            assert_eq!(replay["ok"], true, "{replay:?}");
            assert_eq!(replay["data"]["replayed"], true);
            assert_eq!(replay["evidence"]["stepsRun"], 0);
            assert_eq!(state(), 0);
        });
        let outcome = reader.join();
        desktop.close();
        let closed = session.close();
        let after = SessionEndpoint::capture();
        outcome.unwrap();
        assert_eq!(closed["data"]["processCleanupVerified"], true);
        assert_eq!(closed["data"]["workerCleanup"]["workerExitObserved"], true);
        assert_eq!(closed["data"]["workerCleanup"]["workerIoReleased"], true);
        assert_eq!(before.foreground.zip(after.foreground).map(|(a,b)| a == b), Some(true));
        assert_eq!(before.cursor.zip(after.cursor).map(|(a,b)| a == b), Some(true));
        println!("set-toggle-state={}", json!({"stateCasesPassed":4,"workflowReplaySkippedMutation":true,"cleanupVerified":true}));
    }

    pub(super) fn workflow_form_binding_fixture() {
        let before = SessionEndpoint::capture();
        let OwnedFixture { runtime, id, hash, desktop, fixture_pid, hwnd, .. } = start_owned_fixture();
        let session = owned_session_guard(&runtime, &id);
        let raw_desktop = desktop.0.0 as isize;
        // Resolve ownership before transferring only raw handles to the reader.
        let raw_edit = desktop.child(hwnd, fixture_pid, EDIT_ID).0 as isize;
        let raw_list = desktop.child(hwnd, fixture_pid, LIST_ID).0 as isize;
        assert_eq!(desktop.text(hwnd, fixture_pid, EDIT_ID), EDIT_INITIAL);
        assert_eq!(desktop.list_state(hwnd, fixture_pid).0, -1);
        let reader = thread::spawn(move || {
            let desk = HDESK(raw_desktop as *mut _);
            unsafe { SetThreadDesktop(desk) }.unwrap();
            assert_eq!(unsafe { GetThreadDesktop(GetCurrentThreadId()) }.unwrap(), desk);
            let mut env = RuntimeEnv::new();
            env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into());
            env.insert("WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS".into(), "1".into());
            env.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT".into(), "0".into());
            let runtime = Runtime::new(env);
            // These bounded window messages do not use the UIA readback path.
            let edit_text = || {
                let mut buffer = [0u16; 256];
                let length = read_message(HWND(raw_edit as *mut _), WM_GETTEXT,
                    WPARAM(buffer.len()), LPARAM(buffer.as_mut_ptr() as isize));
                assert!(length < buffer.len(), "Owned form text exceeds readback bound");
                String::from_utf16(&buffer[..length]).unwrap()
            };
            let selected_index = || read_message(HWND(raw_list as *mut _),
                LB_GETCURSEL, WPARAM(0), LPARAM(0)) as isize;
            let assert_receipts_bounded = |result: &serde_json::Map<String, Value>| {
                let summary = wcm_core::result::apply_evidence_level(result.clone(), None, None);
                for view in [&result["evidence"], &json!(summary)] {
                    let serialized = serde_json::to_string(view).unwrap();
                    for text in [EDIT_INITIAL, EDIT_VALUE, "Later owned value", "Item 02", "Item 03"] {
                        assert!(!serialized.contains(text), "Workflow leaked form text");
                    }
                }
                if let Some(receipts) = result["evidence"]["stepReceipts"].as_object() {
                    for receipt in receipts.values() {
                        assert!(receipt["result"].get("data").is_none());
                    }
                }
            };
            for (case, value) in [EDIT_VALUE, ""].into_iter().enumerate() {
                let before_value = edit_text();
                let action_before = SessionEndpoint::capture();
                let workflow = json!({"idempotencyKey":format!("owned-form-value-{case}"),
                    "evidenceLevel":"standard","steps":[
                    {"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":hash,"query":{"controlType":"Edit","automationId":EDIT_ID.to_string()}}},
                    {"tool":"target.read","targetFromStep":0,"arguments":{"includeValue":true}},
                    {"tool":"action.setValue","targetFromStep":0,"arguments":{"value":value}},
                    {"tool":"target.read","targetFromStep":0,"arguments":{"includeValue":true}}
                ]});
                let fresh = runtime.run_tool("workflow.run", &workflow);
                assert_eq!(fresh["ok"], true, "{fresh:?}");
                assert_eq!(fresh["evidence"]["stepsRun"], 4);
                assert_eq!(edit_text(), value);
                assert_eq!(fresh["data"]["targetReads"]["1"]["values"], json!([{"text":before_value}]));
                assert_eq!(fresh["data"]["targetReads"]["3"]["values"], json!([{"text":value}]));
                assert_receipts_bounded(&fresh);
                let receipts = &fresh["evidence"]["stepReceipts"];
                assert_eq!(receipts["0"]["targetBindingSatisfied"], true);
                for index in ["1", "2", "3"] {
                    assert_eq!(receipts[index]["targetFromStep"], 0);
                }
                for index in ["1", "3"] {
                    assert_eq!(receipts[index]["result"]["evidence"]["uiaReadIdentityMatched"], true);
                }
                let action = &receipts["2"]["result"]["evidence"];
                assert_eq!(action["valueVerified"], true);
                assert_eq!(action["expectedValueObserved"], true);
                assert_eq!(action["dispatchPrimitiveAttempts"], 1);
                assert_eq!(action["dispatched"], true);
                assert_eq!(action["verified"], false);
                assert_eq!(action["fallbackAttempted"], false);
                assert_eq!(action["pattern"], "ValuePattern");
                let action_after = SessionEndpoint::capture();
                for (key, observed) in [
                    ("foregroundPreserved", action_before.foreground.zip(action_after.foreground).map(|(a,b)| a == b)),
                    ("cursorPreserved", action_before.cursor.zip(action_after.cursor).map(|(a,b)| a == b)),
                ] {
                    assert_eq!(action.get(key), Some(&json!(observed)), "{fresh:?}");
                }
                let target = fresh["data"]["targetIds"]["0"].as_str().unwrap();
                let later = runtime.run_tool("action.setValue", &json!({
                    "targetId":target,"value":"Later owned value"}));
                assert_eq!(later["ok"], true, "{later:?}");
                assert_eq!(edit_text(), "Later owned value");
                let replay = runtime.run_tool("workflow.run", &workflow);
                assert_eq!(replay["ok"], true, "{replay:?}");
                assert_eq!(replay["data"]["replayed"], true);
                assert_eq!(replay["evidence"]["stepsRun"], 0);
                assert_eq!(edit_text(), "Later owned value");
                assert!(replay["data"].get("targetReads").is_none());
                for index in ["1", "3"] {
                    assert_eq!(replay["data"]["targetReadSummaries"][index]["readContentOmitted"], true);
                }
                for text in [EDIT_INITIAL, EDIT_VALUE, "Later owned value", "Item 02", "Item 03"] {
                    assert!(!serde_json::to_string(&replay).unwrap().contains(text), "Workflow replay leaked form text");
                }
                assert_receipts_bounded(&replay);
            }
            for (case, value, expected, later_value, later_index) in [
                (0, "Item 02", 2, "Item 03", 3),
                (1, "Item 03", 3, "Item 02", 2),
            ] {
                let workflow = json!({"idempotencyKey":format!("owned-form-select-{case}"),
                    "evidenceLevel":"standard","steps":[
                    {"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":hash,"query":{"controlType":"List","automationId":LIST_ID.to_string()}}},
                    {"tool":"action.select","targetFromStep":0,"arguments":{"value":value}}
                ]});
                let fresh = runtime.run_tool("workflow.run", &workflow);
                assert_eq!(fresh["ok"], true, "{fresh:?}");
                assert_eq!(fresh["evidence"]["stepsRun"], 2);
                assert_eq!(selected_index(), expected);
                assert_receipts_bounded(&fresh);
                let receipts = &fresh["evidence"]["stepReceipts"];
                assert_eq!(receipts["0"]["targetBindingSatisfied"], true);
                assert_eq!(receipts["1"]["targetFromStep"], 0);
                let action = &receipts["1"]["result"]["evidence"];
                assert_eq!(action["selectionVerified"], true);
                assert_eq!(action["itemSelectedAfter"], true);
                assert_eq!(action["selectionMatchMode"], "container-exact-name");
                assert_eq!(action["dispatchPrimitiveAttempts"], 1);
                assert_eq!(action["dispatched"], true);
                assert_eq!(action["verified"], false);
                assert_eq!(action["fallbackAttempted"], false);
                assert_eq!(action["pattern"], "SelectionItemPattern");
                let target = fresh["data"]["targetIds"]["0"].as_str().unwrap();
                let later = runtime.run_tool("action.select", &json!({"targetId":target,"value":later_value}));
                assert_eq!(later["ok"], true, "{later:?}");
                assert_eq!(selected_index(), later_index);
                let replay = runtime.run_tool("workflow.run", &workflow);
                assert_eq!(replay["ok"], true, "{replay:?}");
                assert_eq!(replay["data"]["replayed"], true);
                assert_eq!(replay["evidence"]["stepsRun"], 0);
                assert_eq!(selected_index(), later_index);
                assert_receipts_bounded(&replay);
            }
        });
        let outcome = reader.join();
        desktop.close();
        let closed = session.close();
        let after = SessionEndpoint::capture();
        outcome.unwrap();
        assert_eq!(closed["data"]["processCleanupVerified"], true);
        assert_eq!(closed["data"]["workerCleanup"]["workerExitObserved"], true);
        assert_eq!(closed["data"]["workerCleanup"]["workerIoReleased"], true);
        assert_eq!(before.foreground.zip(after.foreground).map(|(a,b)| a == b), Some(true));
        assert_eq!(before.cursor.zip(after.cursor).map(|(a,b)| a == b), Some(true));
        println!("workflow-form-binding={}", json!({"valueCasesPassed":2,"selectionCasesPassed":2,
            "workflowReplaySkippedMutation":true,"independentNativeReadback":true,"cleanupVerified":true}));
    }

    pub(super) fn toggle_readback_fixture() {
        let before = SessionEndpoint::capture();
        let OwnedFixture { runtime, id, hash, desktop, fixture_pid, hwnd, .. } =
            start_owned_fixture_with_args(&["--owned-control-fixture", "--checkbox"]);
        let mut selectors = json!({"controlType":"CheckBox", "automationId":CHECKBOX_ID.to_string()});
        let found = good(&runtime, json!({
            "action":"find", "sessionId":id, "windowHandleHash":hash, "selectors":selectors
        }));
        let runtime_id = found["data"]["workerResult"]["target"]["runtimeIdHash"].as_str().unwrap();
        assert!(!runtime_id.is_empty());
        selectors["runtimeIdHash"] = json!(runtime_id);
        let state = || read_message(desktop.child(hwnd, fixture_pid, CHECKBOX_ID), BM_GETCHECK, WPARAM(0), LPARAM(0));
        let initial = state();
        let mut results = Vec::new();
        for (expected_before, expected_after, expected_check) in [("off", "on", 1), ("on", "off", 0)] {
            let result = call(&runtime, json!({
                "action":"interact", "sessionId":id, "windowHandleHash":hash,
                "operation":"invoke", "selectors":selectors
            }));
            let observed = state();
            let receipt = &result["evidence"];
            println!("toggle {} -> {} independentCheck={observed} method={} primitive={} foreground={} cursor={} workerSafe={}",
                receipt["toggleStateBefore"], receipt["toggleStateAfter"], receipt["verificationMethod"],
                result["data"]["workerResult"]["lastDispatchPrimitive"],
                receipt["foregroundPreserved"], receipt["cursorPreserved"], receipt["workerBackgroundSafe"]);
            let ok = result["ok"] == json!(true);
            results.push((result, expected_before, expected_after, expected_check, observed));
            if !ok { break; }
        }
        let endpoints = close_semantic_fixture(&runtime, &id, desktop, before);
        assert_eq!(initial, 0);
        for (result, previous, current, expected, observed) in results {
            assert_eq!(result["ok"], json!(true), "{}", result["error"]["code"]);
            assert_eq!(observed, expected);
            assert_eq!(result["data"]["workerResult"]["lastDispatchPrimitive"], json!("TogglePattern.Toggle"));
            for receipt in [&result["data"], &result["evidence"]] {
                assert_eq!(receipt["dispatchStage"], json!("acknowledged"));
                assert_eq!(receipt["lastDispatchPrimitive"], result["data"]["workerResult"]["lastDispatchPrimitive"]);
                assert_eq!(receipt["dispatched"], json!(true));
                assert_eq!(receipt["dispatchPrimitiveAttempts"], json!(1));
                assert_eq!(receipt["dispatchPrimitiveAcknowledgements"], json!(1));
                assert_eq!(receipt["verificationMethod"], json!("uia_toggle_readback"));
                assert_eq!(receipt["toggleStateBefore"], json!(previous));
                assert_eq!(receipt["toggleStateAfter"], json!(current));
                assert_eq!(receipt["toggleChangeObserved"], json!(true));
                assert_eq!(receipt["toggleChangeVerified"], json!(true));
                assert_eq!(receipt["postDispatchWindowIdentityVerified"], json!(true));
                assert_eq!(receipt["verified"], json!(false));
                assert_eq!(receipt["foregroundPreserved"], json!(true));
                assert_eq!(receipt["cursorPreserved"], json!(true));
            }
        }
        assert_eq!(endpoints, (Some(true), Some(true)));
    }

    pub(super) fn selection_readback_fixture() {
        let started = Instant::now();
        let before = SessionEndpoint::capture();
        let mut previous = before;
        let OwnedFixture { runtime, id, hash, desktop, fixture_pid, hwnd, .. } = start_owned_fixture();
        record_session_stage("list-start", started, &mut previous);
        let resolve = |mut selectors: Value| {
            let found = good(&runtime, json!({
                "action":"find", "sessionId":id, "windowHandleHash":hash, "selectors":selectors
            }));
            let runtime_id = found["data"]["workerResult"]["target"]["runtimeIdHash"].as_str().unwrap();
            assert!(!runtime_id.is_empty());
            selectors["runtimeIdHash"] = json!(runtime_id);
            selectors
        };
        let list = resolve(json!({"controlType":"List", "automationId":LIST_ID.to_string()}));
        let item = resolve(json!({"controlType":"ListItem", "name":"Item 03"}));
        let click_item = resolve(json!({"controlType":"ListItem", "name":"Item 04"}));
        assert_eq!(desktop.list_state(hwnd, fixture_pid).0, -1);
        record_session_stage("list-resolve", started, &mut previous);
        let mut results = Vec::new();
        for (selectors, text, index, expected) in [
            (&list, "Item 02", SELECTED_INDEX, Ok(true)),
            (&list, "Item 02", SELECTED_INDEX, Ok(false)),
            (&list, "Item 01", SELECTED_INDEX, Err("ambiguous_target")),
            (&list, "  ", SELECTED_INDEX, Err("validation_failed")),
            (&list, "Item 0", SELECTED_INDEX, Err("target_not_found")),
            (&item, "Item 03", 3, Ok(true)),
        ] {
            let step_before = SessionEndpoint::capture();
            let result = call(&runtime, json!({
                "action":"interact", "sessionId":id, "windowHandleHash":hash,
                "operation":"select", "selectors":selectors, "text":text
            }));
            let step_after = SessionEndpoint::capture();
            let observed = desktop.list_state(hwnd, fixture_pid).0;
            let input_changed = step_before.input_tick.zip(step_after.input_tick).map(|(a,b)| a != b);
            println!("selection-receipt={} independentIndex={observed} lastInputTickChanged={input_changed:?}", semantic_evidence(&result));
            let expected_status = result["ok"] == json!(expected.is_ok());
            results.push((result, index, observed, expected, step_before, step_after));
            if !expected_status { break; }
        }
        record_session_stage("list-initial-selections", started, &mut previous);
        let click = call(&runtime, json!({
            "action":"interact", "sessionId":id, "windowHandleHash":hash,
            "operation":"invoke", "selectors":click_item
        }));
        let clicked_index = desktop.list_state(hwnd, fixture_pid).0;
        record_session_stage("list-invoke", started, &mut previous);
        println!("list-invoke={} independentIndex={clicked_index}", semantic_evidence(&click));
        let select = call(&runtime, json!({
            "action":"interact", "sessionId":id, "windowHandleHash":hash,
            "operation":"select", "selectors":click_item, "text":"Item 04"
        }));
        let selected_index = desktop.list_state(hwnd, fixture_pid).0;
        record_session_stage("list-select", started, &mut previous);
        println!("list-select={} independentIndex={selected_index}", semantic_evidence(&select));
        let raw_desktop = desktop.0.0 as isize;
        let raw_window = hwnd.0 as isize;
        let list_hash = hash.clone();
        let discovery_before = SessionEndpoint::capture();
        thread::spawn(move || {
            use windows::Win32::UI::WindowsAndMessaging::{GetGUIThreadInfo, GUITHREADINFO};
            let desk = HDESK(raw_desktop as *mut _);
            unsafe { SetThreadDesktop(desk) }.unwrap();
            assert_eq!(unsafe { GetThreadDesktop(GetCurrentThreadId()) }.unwrap(), desk);
            let hwnd = HWND(raw_window as *mut _);
            let mut pid = 0;
            let owner_thread = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            assert_eq!(pid, fixture_pid);
            assert_ne!(owner_thread, 0);
            let list = unsafe { GetDlgItem(Some(hwnd), LIST_ID) }.unwrap();
            let stable = || {
                let mut gui = GUITHREADINFO { cbSize:std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
                unsafe { GetGUIThreadInfo(owner_thread, &mut gui) }.unwrap();
                (read_message(list, LB_GETCURSEL, WPARAM(0), LPARAM(0)),
                    gui.hwndFocus.0 as isize, gui.hwndActive.0 as isize)
            };
            let initial = stable();
            assert_eq!(initial.0, 4);
            let mut env = RuntimeEnv::new();
            env.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT".into(), "0".into());
            env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
            let runtime = Runtime::new(env);
            for (name, selected) in [("Item 04",true), ("Item 03",false)] {
                let listed = runtime.run_tool("target.list", &json!({"windowHandleHash":list_hash,
                    "controlType":"ListItem","nameExact":name,"isSelected":selected,
                    "timeoutMs":5000,"evidenceLevel":"standard"}));
                assert_eq!(listed["ok"], true, "{listed:?}");
                assert_eq!(listed["data"]["searchComplete"], true, "{listed:?}");
                let rows = listed["data"]["controls"].as_array().unwrap();
                assert_eq!(rows.len(), 1, "{listed:?}");
                assert_eq!(rows[0]["isSelected"], selected);
                assert_eq!(listed["evidence"]["targetStored"], false);
                assert_eq!(stable(), initial);
            }
            for source in ["window.list", "observe.waitFor"] {
                let lookup = if source == "window.list" {
                    json!({"tool":source,"arguments":{"processId":fixture_pid,"titleExact":TITLE}})
                } else {
                    json!({"tool":source,"arguments":{"condition":"window_present","query":{"processId":fixture_pid,"titleExact":TITLE}}})
                };
                let workflow = json!({"idempotencyKey":format!("owned-discovery-{source}"),"steps":[lookup,
                    {"tool":"target.list","windowFromStep":0,"arguments":{"controlType":"ListItem","isSelected":true,"timeoutMs":5000}},
                    {"tool":"target.list","windowFromStep":0,"arguments":{"controlType":"ListItem","isSelected":false,"limit":1,"timeoutMs":5000}}
                ]});
                let fresh = runtime.run_tool("workflow.run", &workflow);
                assert_eq!(fresh["ok"], true, "{fresh:?}");
                let page = &fresh["data"]["controlLists"]["1"];
                assert_eq!(page["windowHandleHash"], list_hash);
                assert_eq!(page["searchComplete"], true);
                assert_eq!(page["controls"][0]["name"], "Item 04");
                assert_eq!(fresh["data"]["controlLists"]["2"]["nextOffset"], 1);
                assert_eq!(fresh["evidence"]["stepReceipts"]["1"]["windowFromStep"], 0);
                assert_eq!(fresh["evidence"]["stepReceipts"]["0"]["windowBindingSatisfied"], true);
                let resolved = runtime.run_tool("target.resolve", &json!({"kind":"uia",
                    "windowHandleHash":page["windowHandleHash"],
                    "query":{"runtimeIdHash":page["controls"][0]["runtimeIdHash"]},
                    "timeoutMs":5000}));
                assert_eq!(resolved["ok"], true, "{resolved:?}");
                let changed: Vec<u16> = "Owned discovery source renamed".encode_utf16().chain(Some(0)).collect();
                unsafe { SetWindowTextW(hwnd, PCWSTR(changed.as_ptr())) }.unwrap();
                let replay = runtime.run_tool("workflow.run", &workflow);
                assert_eq!(replay["ok"], true, "{replay:?}");
                assert_eq!(replay["data"]["replayed"], true);
                assert_eq!(replay["evidence"]["stepsRun"], 0);
                assert!(replay["data"].get("controlLists").is_none());
                assert_eq!(replay["data"]["controlListSummaries"]["1"]["controlsOmitted"], true);
                assert!(!serde_json::to_string(&replay).unwrap().contains("Item 04"));
                let title: Vec<u16> = TITLE.encode_utf16().chain(Some(0)).collect();
                unsafe { SetWindowTextW(hwnd, PCWSTR(title.as_ptr())) }.unwrap();
                assert_eq!(stable(), initial);
            }
            let missing = runtime.run_tool("workflow.run", &json!({"steps":[
                {"tool":"window.list","arguments":{"processId":fixture_pid,"titleExact":"Owned discovery absent window"}},
                {"tool":"target.list","windowFromStep":0}
            ]}));
            assert_eq!(missing["ok"], false, "{missing:?}");
            assert_eq!(missing["evidence"]["stepsRun"], 1);
            assert_eq!(missing["evidence"]["stepReceipts"]["0"]["windowBindingSatisfied"], false);
            assert_eq!(stable(), initial);
        }).join().unwrap();
        let discovery_after = SessionEndpoint::capture();
        assert_eq!(discovery_before.foreground.zip(discovery_after.foreground).map(|(a,b)| a == b), Some(true));
        assert_eq!(discovery_before.cursor.zip(discovery_after.cursor).map(|(a,b)| a == b), Some(true));
        println!("selection-discovery={}", json!({"selectedAndUnselectedReadback":true,
            "independentWin32SelectionUnchanged":true,"focusPreserved":true,
            "foregroundPreserved":true,"cursorPreserved":true,"targetStored":false}));
        let endpoints = close_semantic_fixture(&runtime, &id, desktop, before);
        record_session_stage("list-close", started, &mut previous);
        let mut steps_preserved = true;
        for (result, index, observed, expected, step_before, step_after) in results {
            assert_eq!(result["ok"], json!(expected.is_ok()), "expected {expected:?}, index={observed}, error={}", result["error"]["code"]);
            assert_eq!(index, observed);
            let receipt = &result["evidence"];
            steps_preserved &= receipt["foregroundPreserved"] == json!(true)
                && receipt["cursorPreserved"] == json!(true)
                && step_before.foreground.zip(step_after.foreground).is_some_and(|(a,b)| a == b)
                && step_before.cursor.zip(step_after.cursor).is_some_and(|(a,b)| a == b);
            assert_eq!(receipt["verified"], json!(false));
            assert_eq!(receipt["dispatched"], json!(expected.is_ok()));
            assert_eq!(receipt["selectionMatchMode"], json!(if index == 3 { "direct-target" } else { "container-exact-name" }));
            if let Ok(changed) = expected {
                assert_eq!(receipt["dispatchPrimitiveAttempts"], json!(1));
                assert_eq!(receipt["itemSelectedBefore"], json!(!changed));
                assert_eq!(receipt["itemSelectedAfter"], json!(true));
                assert_eq!(receipt["selectionChangeObserved"], json!(changed));
                assert_eq!(receipt["selectionVerified"], json!(true));
                assert_eq!(receipt["postDispatchWindowIdentityVerified"], json!(true));
            } else if let Err(code) = expected {
                assert_eq!(result["error"]["code"], json!(code));
                assert!(!result["error"]["message"].as_str().unwrap().contains("Item 0"));
                assert_eq!(receipt["dispatchPrimitiveAttempts"], json!(0));
                assert!(receipt.get("selectionVerified").is_none());
            }
        }
        assert!(steps_preserved, "foreground/cursor endpoints not confirmed for every selection step");
        assert_eq!(click["ok"], json!(true), "{}", click["error"]["code"]);
        assert_eq!(select["ok"], json!(true), "{}", select["error"]["code"]);
        assert_eq!(clicked_index, 3);
        assert_eq!(selected_index, 4);
        assert_eq!(click["data"]["workerResult"]["lastDispatchPrimitive"], json!("InvokePattern.Invoke"));
        assert_eq!(select["data"]["workerResult"]["lastDispatchPrimitive"], json!("SelectionItemPattern.Select"));
        for (result, selected, method) in [
            (&click, false, "uia_invoke_selection_observation"),
            (&select, true, "uia_selection_readback"),
        ] {
            for receipt in [&result["data"], &result["evidence"]] {
                assert_eq!(receipt["dispatchStage"], json!("acknowledged"));
                assert_eq!(receipt["lastDispatchPrimitive"], result["data"]["workerResult"]["lastDispatchPrimitive"]);
                assert_eq!(receipt["dispatched"], json!(true));
                assert_eq!(receipt["dispatchPrimitiveAttempts"], json!(1));
                assert_eq!(receipt["dispatchPrimitiveAcknowledgements"], json!(1));
                assert_eq!(receipt["verificationMethod"], json!(method));
                assert_eq!(receipt["itemSelectedBefore"], json!(false));
                assert_eq!(receipt["itemSelectedAfter"], json!(selected));
                assert_eq!(receipt["selectionChangeObserved"], json!(selected));
                assert_eq!(receipt["selectionVerified"], json!(selected));
                assert_eq!(receipt["postDispatchWindowIdentityVerified"], json!(true));
                assert_eq!(receipt["verified"], json!(false));
                assert_eq!(receipt["foregroundPreserved"], json!(true));
                assert_eq!(receipt["cursorPreserved"], json!(true));
            }
        }
        assert_eq!(endpoints, (Some(true), Some(true)));
    }

    pub(super) fn scroll_readback_fixture() {
        let before = SessionEndpoint::capture();
        let OwnedFixture { runtime, id, hash, desktop, fixture_pid, hwnd, .. } = start_owned_fixture();
        let found = good(&runtime, json!({
            "action":"find", "sessionId":id, "windowHandleHash":hash,
            "selectors":{"controlType":"List", "automationId":LIST_ID.to_string()}
        }));
        let runtime_id = found["data"]["workerResult"]["target"]["runtimeIdHash"].as_str().unwrap();
        assert!(!runtime_id.is_empty());
        let mut results = Vec::new();
        for (direction, units) in [("down", 2), ("up", 2), ("up", 1)] {
            let initial = desktop.list_state(hwnd, fixture_pid);
            let result = call(&runtime, json!({
                "action":"interact", "sessionId":id, "windowHandleHash":hash,
                "operation":"scroll", "direction":direction, "units":units,
                "selectors":{"controlType":"List", "automationId":LIST_ID.to_string(), "runtimeIdHash":runtime_id}
            }));
            let observed = desktop.list_state(hwnd, fixture_pid);
            let receipt = &result["evidence"];
            let inspected = call(&runtime, json!({"action":"inspect", "sessionId":id}));
            let last = &inspected["data"]["lastOperation"];
            let retained = inspected["ok"] == true && last["requestId"] == receipt["requestId"]
                && ["interactionPlan", "workerForegroundPreserved", "workerCursorPreserved",
                    "dispatched", "dispatchPrimitiveAcknowledgements", "scrollDirectionVerified"]
                    .iter().all(|key| last.get(key) == receipt.get(key));
            println!("scroll-receipt={}", json!({
                "interactionPlan":receipt["interactionPlan"], "lastOperationRetained":retained,
                "workerForegroundPreserved":receipt["workerForegroundPreserved"],
                "workerCursorPreserved":receipt["workerCursorPreserved"],
                "windowStateChanged":receipt["windowStateChanged"], "providerVerified":receipt["verified"],
                "direction":direction, "beforeIndex":initial.1, "afterIndex":observed.1,
                "beforePercent":receipt["scrollPercentBefore"], "afterPercent":receipt["scrollPercentAfter"],
                "dispatched":receipt["dispatched"], "acknowledgements":receipt["dispatchPrimitiveAcknowledgements"],
                "changed":receipt["scrollChangeObserved"], "verifiedDirection":receipt["scrollDirectionVerified"],
                "foregroundPreserved":receipt["foregroundPreserved"], "cursorPreserved":receipt["cursorPreserved"],
                "backgroundSafe":receipt["backgroundSafe"], "error":result["error"]["code"]
            }));
            let ok = result["ok"] == json!(true);
            results.push((direction, units, initial, observed, result, retained));
            if !ok { break; }
        }
        let endpoints = close_semantic_fixture(&runtime, &id, desktop, before);
        assert_eq!(results.len(), 3);
        for (direction, units, initial, observed, result, retained) in results {
            let receipt = &result["evidence"];
            assert!(retained);
            assert_eq!(receipt["interactionPlan"], json!({
                "operation":"scroll", "direction":direction, "units":units, "timeoutMs":1000,
            }));
            let moved = units == 2;
            assert_eq!(initial.0, observed.0);
            assert_eq!(initial.1 != observed.1, moved);
            assert_eq!(observed.1 > initial.1, direction == "down");
            assert_eq!(receipt["scrollDirection"], json!(direction));
            assert_eq!(receipt["scrollChangeObserved"], json!(moved));
            assert_eq!(receipt["expectedScrollDirectionObserved"], json!(moved));
            assert_eq!(receipt["scrollDirectionVerified"], json!(moved));
            assert_eq!(receipt["verified"], json!(false));
            assert_eq!(receipt["dispatchPrimitiveAttempts"], json!(units));
            if moved || result["ok"] == json!(true) {
                assert_eq!(receipt["dispatched"], json!(true));
                assert_eq!(receipt["dispatchPrimitiveAcknowledgements"], json!(units));
            } else {
                assert_eq!(receipt["dispatched"], Value::Null);
                assert_eq!(receipt["dispatchPrimitiveAcknowledgements"], json!(0));
            }
            assert_eq!(receipt["foregroundPreserved"], json!(true));
            assert_eq!(receipt["cursorPreserved"], json!(true));
        }
        assert_eq!(endpoints, (Some(true), Some(true)));
    }

    fn close_semantic_fixture(
        runtime: &Runtime, id: &str, desktop: FixtureDesktop, before: SessionEndpoint,
    ) -> (Option<bool>, Option<bool>) {
        let session = owned_session_guard(runtime, id);
        desktop.close();
        let closed = session.close();
        assert_eq!(closed["data"]["closed"], json!(true));
        assert_eq!(closed["data"]["processCleanupVerified"], json!(true));
        assert_eq!(closed["data"]["workerCleanup"]["workerExitObserved"], json!(true));
        assert_eq!(closed["data"]["workerCleanup"]["workerIoReleased"], json!(true));
        let after = SessionEndpoint::capture();
        let foreground = before.foreground.zip(after.foreground).map(|(a,b)| a == b);
        let cursor = before.cursor.zip(after.cursor).map(|(a,b)| a == b);
        println!("cleanupVerified=true foregroundPreserved={foreground:?} cursorPreserved={cursor:?}");
        (foreground, cursor)
    }

    fn red_marker_pixels(frame: &wcm_core::providers::vision::DecodedRgba) -> usize {
        frame.rgba.as_chunks::<4>().0.iter()
            .filter(|pixel| pixel[0] > 200 && pixel[1] < 80 && pixel[2] < 80).count()
    }

    fn green_marker_pixels(frame: &wcm_core::providers::vision::DecodedRgba) -> usize {
        frame.rgba.as_chunks::<4>().0.iter()
            .filter(|pixel| pixel[1] > 200 && pixel[0] < 80 && pixel[2] < 80).count()
    }

    pub(super) fn capture_close_fixture() {
        let started = Instant::now();
        let initial = SessionEndpoint::capture();
        let OwnedFixture { runtime, id, hash, desktop: control_desktop, hwnd, .. } = start_owned_fixture();
        let session = owned_session_guard(&runtime, &id);
        let desktop = control_desktop;
        desktop.prepare_frame(hwnd);
        let before = SessionEndpoint::capture();
        let capture_started = Instant::now();
        let captured = call(&runtime, json!({
            "action":"capture", "sessionId":id, "windowHandleHash":hash, "includePixels":true,
        }));
        let after = SessionEndpoint::capture();
        let elapsed = capture_started.elapsed().as_millis();
        let parent = if captured["ok"] == true { &captured["data"] } else { &captured["evidence"] };
        let frame = marker_frame_observation(parent);
        let native = &parent["workerResult"];
        let print = &native["printWindowWorker"];
        let mut print_cleanup = json!({});
        for key in ["workerExitObserved", "ioCompleted", "ipcHandlesReleased", "cleanupPending"] {
            print_cleanup[key] = print[key].clone();
        }
        let verified = captured["ok"] == true && parent["captureReliable"] == true && frame["redMarkerObserved"] == true;
        println!("owned-capture-close={}", json!({
            "resultOk":captured["ok"], "errorCode":captured["error"]["code"], "durationMs":captured["durationMs"],
            "workerRequestSubmitted":parent["workerRequestSubmitted"], "workerRequestCompleted":parent["workerRequestCompleted"],
            "captureRoute":parent["captureRoute"], "captureReliable":parent["captureReliable"],
            "wgcError":native["wgcError"].as_str().map(|s| s.chars().take(256).collect::<String>()),
            "wgcCleanupAttempts":native["wgcCleanup"]["primitiveAttempts"],
            "wgcCleanupAcknowledged":native["wgcCleanup"]["apiAcknowledged"], "printWindowWorker":print_cleanup,
            "windowMinimizedBefore":parent["windowMinimizedBefore"], "windowMinimizedAfter":parent["windowMinimizedAfter"],
            "windowStateChanged":parent["windowStateChanged"], "backgroundSafe":parent["backgroundSafe"],
            "dispatched":parent["dispatched"], "visualChangeObserved":parent["visualChangeObserved"],
            "providerVerified":parent["verified"], "observationStatus":parent["observationStatus"],
            "decodedFrame":frame, "expectedMarkerVerified":verified,
            "fixtureSessionObservation":session_stage_observation("capture", elapsed, before, after),
        }));
        desktop.close();
        let closed = session.close();
        let endpoints = session_stage_observation("capture_close", started.elapsed().as_millis(), initial, SessionEndpoint::capture());
        println!("owned-session-stage={endpoints}");
        assert_eq!(closed["data"]["closed"], true);
        assert_eq!(closed["data"]["processCleanupVerified"], true);
        assert_eq!(closed["data"]["workerCleanup"]["workerExitObserved"], true);
        assert_eq!(closed["data"]["workerCleanup"]["workerIoReleased"], true);
        assert!(verified);
        assert_eq!(parent["workerRequestCompleted"], true);
        assert_eq!(parent["dispatched"], false);
        assert_eq!(parent["verified"], false);
        assert_eq!(parent.get("visualChangeObserved"), Some(&Value::Null));
        assert_eq!(parent["observationStatus"], "baseline_established");
        if let Some(error) = native["wgcError"].as_str().filter(|e| e.starts_with("GraphicsCaptureItem reported non-positive dimensions")) {
            let (width, height) = error.rsplit_once(": ").unwrap().1.split_once('x').unwrap();
            let dimensions = (width.parse::<i32>().unwrap(), height.parse::<i32>().unwrap());
            assert!(dimensions.0 <= 0 || dimensions.1 <= 0);
            assert_eq!(native["wgcCleanup"]["registeredPrimitives"], 0);
            assert_eq!(native["wgcCleanup"].get("apiAcknowledged"), Some(&Value::Null));
        }
        if parent["captureRoute"] == "print-window" {
            assert_eq!(print["workerExitObserved"], true);
            assert_eq!(print["ioCompleted"], true);
            assert_eq!(print["ipcHandlesReleased"], true);
            assert_eq!(print["cleanupPending"], false);
        }
        assert_eq!(endpoints["foregroundPreserved"], true);
        assert_eq!(endpoints["cursorPreserved"], true);
    }

    pub(super) fn acceptance() {
        window_bounds_fixture();
        document_readback_fixture();
        set_toggle_state_fixture();
        workflow_form_binding_fixture();
        subtree_list_fixture();
        scroll_state_fixture();
        scroll_percent_fixture();
        scroll_into_view_fixture();
        let foreground_before = unsafe { GetForegroundWindow() }.0 as isize;
        assert_ne!(foreground_before, 0, "independent foreground sample unavailable");
        let cursor_before = sample_physical_cursor();
        let session_trace_started = Instant::now();
        let mut session_trace_previous = SessionEndpoint::capture();
        let OwnedFixture { runtime, created, started, launched, id, hash, desktop: control_desktop, fixture_pid, hwnd } = start_owned_fixture();
        let session = owned_session_guard(&runtime, &id);
        // Locals drop in reverse order. Release our desktop handle before closing the session.
        let desktop = control_desktop;
        let foreign = call(
            &runtime,
            json!({
                "action":"capture","sessionId":id,"windowHandleHash":"0123456789abcdef"
            }),
        );
        assert_eq!(foreign["error"]["code"], json!("target_not_found"));
        assert_eq!(foreign["evidence"]["dispatched"], json!(false));
        desktop.prepare_frame(hwnd);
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
            first["data"]["workerResult"]["observationStatus"],
            json!("baseline_established")
        );
        assert_eq!(
            first["data"]["workerResult"]["captureFrameByteBudget"],
            json!(64 * 1024 * 1024)
        );
        assert_eq!(
            first["data"]["workerResult"]["captureFrameByteCount"],
            json!(
                first["data"]["workerResult"]["width"].as_u64().unwrap()
                    * first["data"]["workerResult"]["height"].as_u64().unwrap()
                    * 4
            )
        );
        let first_inspected = good(&runtime, json!({"action":"inspect","sessionId":id}));
        for key in [
            "captureRoute", "captureReliable", "captureAttempted", "captureProduced",
            "captureFrameReadbackCompleted", "captureOutputDelivered", "printWindowFallbackAttempted",
            "captureFrameDimensions", "captureFrameByteCount", "captureFrameByteBudget",
        ] {
            let native = first["data"]["workerResult"].get(key).unwrap();
            assert_eq!(first["data"].get(key), Some(native), "{key}");
            assert_eq!(first["evidence"].get(key), Some(native), "{key}");
            assert_eq!(first_inspected["data"]["lastOperation"].get(key), Some(native), "{key}");
        }
        if first["data"]["workerResult"]["captureRoute"] == json!("print-window") {
            let worker = first["data"]["workerResult"].get("printWindowWorker").unwrap();
            assert_eq!(first["data"].get("printWindowWorker"), Some(worker));
            assert_eq!(first["evidence"].get("printWindowWorker"), Some(worker));
            assert_eq!(
                first_inspected["data"]["lastOperation"].get("printWindowWorker"),
                Some(worker),
            );
            for key in [
                "workerRequestSubmitted", "workerReplyReceived", "workerReplyCompleted",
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
            let worker_desktop = &worker["desktop"];
            assert_eq!(worker_desktop["bindingVerified"], json!(true));
            assert_eq!(worker_desktop["cleanupCompleted"], json!(true));
            assert_eq!(worker_desktop["desktopSwitchAttempted"], json!(false));
            assert_eq!(worker_desktop["expectedDesktopName"], created["data"]["desktopName"]);
            assert_eq!(worker_desktop["threadDesktopName"], created["data"]["desktopName"]);
        }
        assert!(!first_inspected["data"]["lastOperation"].as_object().unwrap().contains_key("workerResult"));
        assert!(!first_inspected["data"]["lastOperation"].as_object().unwrap().contains_key("pngBase64"));
        let before_frame = wcm_core::providers::vision::decode_png_bytes(
            &STANDARD
                .decode(first["data"]["workerResult"]["pngBase64"].as_str().unwrap())
                .unwrap(),
        )
        .unwrap();
        let red = red_marker_pixels(&before_frame);
        let root_found = good(
            &runtime,
            json!({
                "action":"find","sessionId":id,"windowHandleHash":hash,
                "selectors":{"controlType":"Window","name":TITLE}
            }),
        );
        assert_eq!(
            root_found["data"]["workerResult"]["target"]["name"],
            json!(TITLE),
            "General UIA find must continue to include its window root."
        );
        assert_eq!(
            root_found["data"]["workerResult"]["target"]["windowHandleHash"],
            json!(hash)
        );
        let found = good(
            &runtime,
            json!({
                "action":"find","sessionId":id,"windowHandleHash":hash,
                "selectors":{"controlType":"Button","name":"Commit marker"}
            }),
        );
        let target = &found["data"]["workerResult"]["target"];
        let invoke_before = SessionEndpoint::capture();
        let invoked = call(
            &runtime,
            json!({
                "action":"interact","sessionId":id,"windowHandleHash":hash,
                "operation":"invoke","selectors":{
                    "controlType":"Button","name":"Commit marker","runtimeIdHash":target["runtimeIdHash"]
                }
            }),
        );
        let invoke_after = SessionEndpoint::capture();
        let mut receipt = invoke_receipt(&invoked);
        receipt["fixtureForegroundPreserved"] = json!(invoke_before.foreground.zip(invoke_after.foreground).map(|(a,b)| a == b));
        receipt["fixtureCursorPreserved"] = json!(invoke_before.cursor.zip(invoke_after.cursor).map(|(a,b)| a == b));
        println!("owned-invoke-receipt={receipt}");
        assert_eq!(invoked["ok"], true, "{receipt}");
        assert_eq!(invoked["data"]["dispatched"], json!(true));
        assert_eq!(invoked["data"]["verified"], json!(false));
        assert_eq!(
            invoked["data"]["workerResult"]["postDispatchWindowIdentityVerified"],
            json!(true)
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let inspect = call(&runtime, json!({"action":"inspect","sessionId":id}));
            let observed = inspect["data"]["windows"].as_array().map(|windows| windows.iter().any(|window| {
                window["windowHandleHash"] == hash && window["title"] == CLICKED
            }));
            if inspect["ok"] != true || observed != Some(false) || Instant::now() >= deadline {
                receipt["expectedTitleObserved"] = json!(observed);
                receipt["titleReadback"] = setup_receipt(&inspect);
                println!("owned-invoke-title={receipt}");
                assert_eq!(inspect["ok"], true, "{receipt}");
                assert_eq!(observed, Some(true), "Expected owned fixture title was not independently observed.");
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        desktop.prepare_frame(hwnd);
        let second = call(
            &runtime,
            json!({
                "action":"capture","sessionId":id,"windowHandleHash":hash,"includePixels":true
            }),
        );
        let mut readback = setup_receipt(&second);
        readback["expectedTitleObserved"] = receipt["expectedTitleObserved"].clone();
        readback["expectedMarkerResultVerified"] = Value::Null;
        println!("owned-invoke-capture={readback}");
        assert_eq!(second["ok"], true, "{readback}");
        let second_geometry = desktop.frame_geometry(hwnd, fixture_pid);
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
        let green = green_marker_pixels(&after_frame);
        readback["expectedMarkerResultVerified"] = json!(red > 32 && green > 32);
        readback["redMarkerPixelsBefore"] = json!(red);
        readback["greenMarkerPixelsAfter"] = json!(green);
        println!("owned-invoke-marker={readback}");
        assert!(
            red > 32 && green > 32,
            "Expected marker pixels did not change: red={red}, green={green}"
        );
        let stable = good(
            &runtime,
            json!({"action":"capture","sessionId":id,"windowHandleHash":hash,"includePixels":true}),
        );
        let decode_frame = |result: &Value| {
            wcm_core::providers::vision::decode_png_bytes(
                &STANDARD.decode(result["data"]["workerResult"]["pngBase64"].as_str().unwrap()).unwrap(),
            ).unwrap()
        };
        let stable_geometry = desktop.frame_geometry(hwnd, fixture_pid);
        let stable_pixels = decode_frame(&stable);
        let mut stable_frame_comparison = capture_frame_comparison(
            &second, &after_frame, &stable, &stable_pixels,
        );
        stable_frame_comparison["fixtureRegions"] = fixture_region_comparison(
            &second, &after_frame, second_geometry,
            &stable, &stable_pixels, stable_geometry,
        );
        stable_frame_comparison["fixturePaintAfterPair"] =
            desktop.paint_progress_after_pair(hwnd, fixture_pid);
        println!("owned-stable-frame-comparison={stable_frame_comparison}");
        assert_eq!(
            stable["data"]["visualChangeObserved"],
            stable_frame_comparison["decodedFrameChanged"],
            "Stable frame-hash observation must match independently decoded dimensions and pixels: {stable_frame_comparison}",
        );
        assert_eq!(
            stable["data"]["visualChangeObserved"],
            json!(false),
            "An unchanged fixture must retain its frame hash: before={}, after={}.",
            second["data"]["workerResult"]["frameHash"],
            stable["data"]["workerResult"]["frameHash"],
        );
        assert_eq!(
            stable["data"]["observationStatus"],
            json!("no_change_observed")
        );

        let minimized_visible_before = unsafe { ShowWindow(hwnd, SW_MINIMIZE) }.as_bool();
        let minimized = await_minimized(&runtime, &id, &hash, true);
        let failed_capture = call(
            &runtime,
            json!({"action":"capture","sessionId":id,"windowHandleHash":hash}),
        );
        assert_eq!(failed_capture["ok"], json!(false));
        assert_eq!(
            failed_capture["error"]["code"],
            json!("provider_unavailable")
        );
        let failed_capture_evidence = &failed_capture["evidence"];
        assert_eq!(
            failed_capture_evidence["workerRequestCompleted"],
            json!(true)
        );
        assert_eq!(failed_capture_evidence["baselineReset"], json!(true));
        assert_eq!(
            failed_capture_evidence["observationStatus"],
            json!("unavailable")
        );
        assert_eq!(failed_capture_evidence["visualChangeObserved"], Value::Null);
        assert_eq!(
            failed_capture_evidence["workerResult"]["degradedReason"],
            json!("minimized_no_frame")
        );
        assert_eq!(
            failed_capture_evidence["workerResult"]["windowMinimizedBefore"],
            json!(true)
        );
        assert_eq!(
            failed_capture_evidence["workerResult"]["windowMinimizedAfter"],
            json!(true)
        );
        assert_eq!(
            failed_capture_evidence["workerResult"]["windowStateChanged"],
            json!(false)
        );
        assert_eq!(
            failed_capture_evidence["minimizedStrategy"],
            json!("report_only")
        );
        assert_eq!(
            failed_capture_evidence["minimizedWakeAttempted"],
            json!(false)
        );
        // The completed IPC request reached the worker, but report_only stopped
        // before WGC or PrintWindow. Request completion is not a capture attempt.
        assert_eq!(failed_capture_evidence["captureAttempted"], json!(false));
        assert_eq!(
            failed_capture_evidence["workerResult"]["captureAttempted"],
            json!(false)
        );
        assert_eq!(
            failed_capture_evidence["workerResult"]["printWindowFallbackAttempted"],
            json!(false)
        );
        assert_eq!(failed_capture_evidence["captureProduced"], json!(false));
        let default_still_minimized = await_minimized(&runtime, &id, &hash, true);
        assert_eq!(default_still_minimized["minimized"], json!(true));
        let restored_visible_before = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) }.as_bool();
        let restored = await_minimized(&runtime, &id, &hash, false);
        assert_eq!(restored["title"], json!(CLICKED));
        desktop.prepare_frame(hwnd);
        let recovered = good(
            &runtime,
            json!({"action":"capture","sessionId":id,"windowHandleHash":hash,"includePixels":true}),
        );
        assert_eq!(recovered["data"]["visualChangeObserved"], Value::Null);
        assert_eq!(
            recovered["data"]["observationStatus"],
            json!("baseline_established")
        );
        let recovery_geometry = desktop.frame_geometry(hwnd, fixture_pid);
        let recovery_frame = decode_frame(&recovered);
        let recovery_green = green_marker_pixels(&recovery_frame);
        assert!(recovery_green > 32);
        let recovery_stable = good(
            &runtime,
            json!({"action":"capture","sessionId":id,"windowHandleHash":hash,"includePixels":true}),
        );
        let recovery_stable_geometry = desktop.frame_geometry(hwnd, fixture_pid);
        let recovery_stable_frame = decode_frame(&recovery_stable);
        let recovery_stable_green = green_marker_pixels(&recovery_stable_frame);
        let mut recovery_frame_comparison = capture_frame_comparison(
            &recovered, &recovery_frame, &recovery_stable, &recovery_stable_frame,
        );
        recovery_frame_comparison["fixtureRegions"] = fixture_region_comparison(
            &recovered, &recovery_frame, recovery_geometry,
            &recovery_stable, &recovery_stable_frame, recovery_stable_geometry,
        );
        recovery_frame_comparison["greenMarkerPixelsBefore"] = json!(recovery_green);
        recovery_frame_comparison["greenMarkerPixelsAfter"] = json!(recovery_stable_green);
        recovery_frame_comparison["fixturePaintAfterPair"] =
            desktop.paint_progress_after_pair(hwnd, fixture_pid);
        println!("owned-recovery-frame-comparison={recovery_frame_comparison}");
        assert!(recovery_stable_green > 32, "Missing recovery marker: {recovery_frame_comparison}");
        assert_eq!(
            recovery_stable["data"]["visualChangeObserved"],
            recovery_frame_comparison["decodedFrameChanged"],
            "Recovery frame-hash observation must match independently decoded dimensions and pixels: {recovery_frame_comparison}",
        );
        assert_eq!(
            recovery_stable["data"]["visualChangeObserved"],
            json!(false),
            "An unchanged recovered fixture must retain its frame hash: {recovery_frame_comparison}",
        );
        let explicit_minimize_visible_before = unsafe { ShowWindow(hwnd, SW_MINIMIZE) }.as_bool();
        let explicit_minimized = await_minimized(&runtime, &id, &hash, true);
        let explicit_wake_before = SessionEndpoint::capture();
        let explicit_wake = call(
            &runtime,
            json!({
                "action":"capture","sessionId":id,"windowHandleHash":hash,
                "minimizedStrategy":"background_wake","includePixels":true
            }),
        );
        let explicit_wake_after = SessionEndpoint::capture();
        let explicit_wake_receipt = wake_capture_record(&explicit_wake, explicit_wake_before, explicit_wake_after);
        println!("owned-explicit-wake-capture-receipt={explicit_wake_receipt}");
        let wake_succeeded = explicit_wake["ok"] == json!(true);
        assert!(wake_succeeded, "A checked owned non-input desktop must admit this restored bottom fixture: {explicit_wake_receipt}");
        let wake_data = &explicit_wake["data"];
        let wake_native = &wake_data["workerResult"];
        assert_eq!(wake_data["wakeCapturePolicy"], json!("owned_non_input_desktop"));
        assert_eq!(wake_data["wakeCaptureAdmitted"], json!(true));
        for stage in ["beforeWake", "beforeCapture", "afterOperation"] {
            let check = &wake_data["ownedWakeDesktopChecks"][stage];
            assert_eq!(check["checkPassed"], json!(true), "{stage}: {explicit_wake_receipt}");
            assert_eq!(check["desktopIsInput"], json!(false));
            assert_eq!(check["threadDesktopName"], check["expectedDesktopName"]);
            assert_eq!(check["ownedDesktopName"], check["expectedDesktopName"]);
        }
        assert_eq!(wake_data["workerRequestCompleted"], json!(true));
        assert_eq!(wake_data["workerCaptureObservationStage"], json!("reply_received"));
        assert_eq!(wake_data["verified"], json!(false));
        assert_eq!(wake_data["minimizedStrategy"], json!("background_wake"));
        assert_eq!(wake_data["minimizedWakeAttempted"], json!(true));
        assert_eq!(wake_data["minimizedWakeApplied"], json!(true));
        assert_eq!(wake_data["wokeFromMinimized"], json!(true));
        assert_eq!(wake_data["zOrderLowered"], json!(true));
        assert_eq!(wake_data["wakeZOrderAtBottom"], json!(true));
        assert_eq!(wake_data["wakeZOrderAboveShell"], Value::Null);
        assert_eq!(wake_data["wakeZOrderBoundary"], json!("absolute_bottom"));
        assert_eq!(wake_data["wakeTargetIdentityPhase"], "after_settle");
        assert_eq!(wake_data["wakeSettledMinimized"], false);
        assert_eq!(wake_data["wakeSettledZOrder"], json!({
            "atBottom":true, "aboveShell":null, "boundary":"absolute_bottom",
        }));
        assert_eq!(
            wake_data["wakeZOrderObservationScope"],
            json!("non_topmost_top_level_absolute_or_immediate_shell_neighbor_snapshot")
        );
        let wake_bottom_readback = unsafe { GetWindow(hwnd, GW_HWNDLAST) }.unwrap();
        assert_eq!(wake_bottom_readback, hwnd);
        let mut wake_info = WINDOWINFO {
            cbSize: std::mem::size_of::<WINDOWINFO>() as u32,
            ..Default::default()
        };
        unsafe { GetWindowInfo(hwnd, &mut wake_info) }.unwrap();
        assert_eq!(wake_info.dwExStyle.0 & WS_EX_TOPMOST.0, 0);
        assert_eq!(wake_data["windowMinimizedBefore"], json!(true));
        assert_eq!(wake_data["windowMinimizedAfter"], json!(false));
        assert_eq!(wake_data["windowStateChanged"], json!(true));
        assert_eq!(wake_data["foregroundPreserved"], json!(true));
        assert_eq!(wake_data["cursorPreserved"], json!(true));
        assert_eq!(
            wake_native["preDispatchWindowIdentityVerified"],
            json!(true)
        );
        assert_eq!(
            wake_native["postDispatchWindowIdentityVerified"],
            json!(true)
        );
        assert_eq!(wake_data["dispatched"], json!(false));
        assert_eq!(wake_data["dispatchPrimitiveAttempts"], json!(0));
        assert_eq!(wake_data["wakeTargetIdentityMatched"], json!(true));
        for key in ["wakeForegroundPreserved", "wakeCursorPreserved"] {
            assert_ne!(wake_data[key], json!(false));
            if wake_data[key].is_null() {
                assert_eq!(wake_data["backgroundSafe"], json!(false));
                assert_eq!(wake_data["workerBackgroundSafe"], json!(false));
            }
        }
        assert_eq!(wake_data["postWakeWindowIdentityVerified"], json!(true));
        assert_eq!(wake_data["captureAttempted"], json!(true));
        assert_eq!(wake_data["captureProduced"], json!(true));
        assert_eq!(wake_data["captureReliable"], json!(true));
        assert_eq!(wake_data["observationCompleted"], json!(true));
        let wake_frame = &explicit_wake_receipt["decodedFrame"];
        assert_eq!(wake_frame["decodeCompleted"], json!(true), "{explicit_wake_receipt}");
        let count = wake_frame["greenPixelCount"].as_u64().unwrap() as usize;
        assert!(count > 32, "{explicit_wake_receipt}");
        let explicit_wake_green = Some(count);
        let worker_restored = await_minimized(&runtime, &id, &hash, false);
        assert_eq!(worker_restored["title"], json!(CLICKED));
        let wake_inspected = good(&runtime, json!({"action":"inspect","sessionId":id}));
        assert_eq!(
            wake_inspected["data"]["lastOperation"]["action"],
            json!("capture")
        );
        for key in [
            "minimizedStrategy",
            "preDispatchWindowIdentityVerified",
            "postDispatchWindowIdentityVerified",
            "workerCaptureObservationStage",
            "minimizedWakeAttempted",
            "minimizedWakeApplied",
            "windowMinimizedBefore",
            "windowMinimizedAfter",
            "windowStateChanged",
            "zOrderLowered",
            "wakeZOrderAtBottom",
            "wakeZOrderAboveShell",
            "wakeZOrderBoundary",
            "wakeSettledZOrder",
            "wakeSettledMinimized",
            "wakeZOrderObservationScope",
            "wakeForegroundPreserved",
            "wakeCursorPreserved",
            "wakeTargetIdentityScope",
            "wakeTargetIdentityPhase",
            "wakeTargetIdentityMatched",
            "postWakeWindowIdentityVerified",
            "wakeCapturePolicy",
            "wakeCaptureAdmitted",
            "ownedWakeDesktopChecks",
            "captureAttempted",
            "captureProduced",
            "captureReliable",
            "captureFrameReadbackCompleted",
            "captureOutputDelivered",
            "printWindowFallbackAttempted",
            "captureFrameDimensions",
            "captureFrameByteCount",
            "captureFrameByteBudget",
            "captureStage",
            "wgcFrameTiming",
            "wgcCleanup",
            "wgcCleanupFailed",
        ] {
            assert_eq!(wake_inspected["data"]["lastOperation"].get(key), wake_data.get(key), "{key}");
        }
        let wake_followup = good(
            &runtime,
            json!({"action":"capture","sessionId":id,"windowHandleHash":hash,"includePixels":true}),
        );
        assert_eq!(wake_followup["data"]["observationCompleted"], json!(true));
        let wake_followup_frame = wcm_core::providers::vision::decode_png_bytes(
            &STANDARD
                .decode(
                    wake_followup["data"]["workerResult"]["pngBase64"]
                        .as_str()
                        .unwrap(),
                )
                .unwrap(),
        )
        .unwrap();
        let wake_followup_green = wake_followup_frame
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[1] > 200 && pixel[0] < 80 && pixel[2] < 80)
            .count();
        assert!(wake_followup_green > 32);
        // Only our own fixture rejects the requested bottom position. The API can
        // still acknowledge success; neither endpoint readback may report bottom.
        unsafe {
            SetWindowPos(
                hwnd,
                Some(HWND_TOP),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )
        }
        .unwrap();
        let rejected_initial_bottom = unsafe { GetWindow(hwnd, GW_HWNDLAST) }.unwrap();
        assert_ne!(rejected_initial_bottom, hwnd);
        assert_eq!(
            read_message(hwnd, REJECT_BOTTOM_MESSAGE, WPARAM(1), LPARAM(0)),
            1
        );
        let rejected_minimize_visible_before = unsafe { ShowWindow(hwnd, SW_MINIMIZE) }.as_bool();
        let rejected_minimized = await_minimized(&runtime, &id, &hash, true);
        let rejected_wake_before = SessionEndpoint::capture();
        let rejected_wake = call(
            &runtime,
            json!({
                "action":"capture","sessionId":id,"windowHandleHash":hash,
                "minimizedStrategy":"background_wake","includePixels":true
            }),
        );
        let rejected_wake_after = SessionEndpoint::capture();
        let rejected_wake_receipt = wake_capture_record(&rejected_wake, rejected_wake_before, rejected_wake_after);
        println!("owned-rejected-wake-capture-receipt={rejected_wake_receipt}");
        assert_eq!(rejected_wake["ok"], json!(false));
        assert_eq!(rejected_wake["error"]["code"], json!("provider_unavailable"));
        let rejected_data = &rejected_wake["evidence"];
        assert_eq!(rejected_data["wakeCapturePolicy"], json!("owned_non_input_desktop"));
        assert_eq!(rejected_data["wakeCaptureAdmitted"], json!(false));
        assert_eq!(rejected_data["ownedWakeDesktopChecks"]["beforeWake"]["checkPassed"], json!(true));
        assert_eq!(rejected_data["ownedWakeDesktopChecks"]["beforeCapture"], Value::Null);
        assert_eq!(rejected_data["ownedWakeDesktopChecks"]["afterOperation"]["checkPassed"], json!(true));
        assert_eq!(rejected_data["workerRequestCompleted"], json!(true));
        assert_eq!(rejected_data["workerCaptureObservationStage"], json!("reply_received"));
        assert_eq!(rejected_data["minimizedWakeApplied"], json!(true));
        assert_eq!(rejected_data["windowStateChanged"], json!(true));
        assert_eq!(rejected_data["zOrderLowered"], json!(true));
        assert_eq!(rejected_data["wakeZOrderAtBottom"], json!(false), "{rejected_wake}");
        assert_eq!(rejected_data["wakeZOrderAboveShell"], json!(false), "{rejected_wake}");
        assert_eq!(rejected_data["wakeZOrderBoundary"], json!("unconfirmed"));
        assert!(rejected_data["wakeError"].as_str().unwrap().contains("Z-order bottom"));
        let rejected_bottom_readback = unsafe { GetWindow(hwnd, GW_HWNDLAST) }.unwrap();
        assert_ne!(rejected_bottom_readback, hwnd);
        let rejected_restored = await_minimized(&runtime, &id, &hash, false);
        assert_eq!(rejected_data["backgroundSafe"], json!(false));
        assert_eq!(rejected_data["workerBackgroundSafe"], json!(false));
        assert_eq!(rejected_data["captureAttempted"], json!(false));
        assert_eq!(rejected_data["captureProduced"], json!(false));
        for key in [
            "captureFrameReadbackCompleted",
            "captureOutputDelivered",
            "printWindowFallbackAttempted",
        ] {
            assert_eq!(rejected_data[key], json!(false), "{key}");
            assert_eq!(rejected_data["workerResult"][key], json!(false), "{key}");
        }
        assert_eq!(rejected_data["captureReliable"], json!(false));
        assert_eq!(rejected_data["baselineReset"], json!(true));
        assert_eq!(rejected_data["dispatchPrimitiveAttempts"], json!(0));
        assert_eq!(rejected_data["foregroundPreserved"], json!(true));
        assert_eq!(rejected_data["cursorPreserved"], json!(true));
        assert!(rejected_data["workerResult"].get("pngBase64").is_none());
        let rejected_inspected = good(&runtime, json!({"action":"inspect","sessionId":id}));
        for key in [
            "zOrderLowered",
            "workerCaptureObservationStage",
            "wakeZOrderAtBottom",
            "wakeZOrderAboveShell",
            "wakeZOrderBoundary",
            "wakeZOrderObservationScope",
            "wakeError",
            "wakeForegroundPreserved",
            "wakeCursorPreserved",
            "wakeTargetIdentityScope",
            "wakeTargetIdentityPhase",
            "wakeTargetIdentityMatched",
            "postWakeWindowIdentityVerified",
            "wakeCapturePolicy",
            "wakeCaptureAdmitted",
            "ownedWakeDesktopChecks",
            "windowStateChanged",
            "captureAttempted",
            "captureFrameReadbackCompleted",
            "captureOutputDelivered",
            "printWindowFallbackAttempted",
            "preDispatchWindowIdentityVerified",
            "postDispatchWindowIdentityVerified",
        ] {
            assert_eq!(rejected_inspected["data"]["lastOperation"][key], rejected_data[key]);
        }
        assert_eq!(
            read_message(hwnd, REJECT_BOTTOM_MESSAGE, WPARAM(0), LPARAM(0)),
            1
        );
        let rejected_recovery = good(
            &runtime,
            json!({"action":"capture","sessionId":id,"windowHandleHash":hash}),
        );
        assert_eq!(rejected_recovery["data"]["observationStatus"], json!("baseline_established"));
        assert_eq!(rejected_recovery["data"]["visualChangeObserved"], Value::Null);
        let initial_value = desktop.text(hwnd, fixture_pid, EDIT_ID);
        assert_eq!(initial_value, EDIT_INITIAL);
        let edit_found = good(
            &runtime,
            json!({
                "action":"find","sessionId":id,"windowHandleHash":hash,
                "selectors":{"controlType":"Edit","automationId":EDIT_ID.to_string()}
            }),
        );
        let edit_selectors = json!({
            "controlType":"Edit","automationId":EDIT_ID.to_string(),
            "runtimeIdHash":edit_found["data"]["workerResult"]["target"]["runtimeIdHash"],
        });
        let set_value = good(
            &runtime,
            json!({
                "action":"interact","sessionId":id,"windowHandleHash":hash,
                "operation":"setValue","selectors":edit_selectors,"text":EDIT_VALUE
            }),
        );
        assert_eq!(set_value["data"]["dispatched"], json!(true));
        assert_eq!(set_value["data"]["verified"], json!(false));
        let written_value = desktop.text(hwnd, fixture_pid, EDIT_ID);
        assert_eq!(written_value, EDIT_VALUE);
        let clear_value = good(
            &runtime,
            json!({
                "action":"interact","sessionId":id,"windowHandleHash":hash,
                "operation":"setValue","selectors":edit_selectors,"text":""
            }),
        );
        assert_eq!(clear_value["data"]["dispatched"], json!(true));
        assert_eq!(clear_value["data"]["verified"], json!(false));
        let cleared_value = desktop.text(hwnd, fixture_pid, EDIT_ID);
        assert_eq!(cleared_value, "");

        let list_found = good(
            &runtime,
            json!({
                "action":"find","sessionId":id,"windowHandleHash":hash,
                "selectors":{"controlType":"List","automationId":LIST_ID.to_string(),"name":LIST_NAME}
            }),
        );
        assert_eq!(
            list_found["data"]["workerResult"]["target"]["name"],
            json!(LIST_NAME),
            "The controlled container must have the same Name as its exact child."
        );
        let list_selectors = json!({
            "controlType":"List","automationId":LIST_ID.to_string(),
            "runtimeIdHash":list_found["data"]["workerResult"]["target"]["runtimeIdHash"],
        });
        let selection_before = desktop.list_state(hwnd, fixture_pid);
        assert_eq!(selection_before.0, -1);
        let selected = good(
            &runtime,
            json!({
                "action":"interact","sessionId":id,"windowHandleHash":hash,
                "operation":"select","selectors":list_selectors,"text":"Item 02"
            }),
        );
        assert_eq!(selected["data"]["dispatched"], json!(true));
        assert_eq!(selected["data"]["verified"], json!(false));
        let selection_after = desktop.list_state(hwnd, fixture_pid);
        assert_eq!(
            selection_after.0,
            SELECTED_INDEX,
            "Selection dispatch is not proof of the requested item: {}",
            semantic_evidence(&selected)
        );
        assert_eq!(
            selected["data"]["workerResult"]["selectionMatchMode"],
            json!("container-exact-name")
        );
        assert_eq!(
            selected["data"]["workerResult"]["selectionSearchScope"],
            json!("descendants")
        );
        desktop.prepare_frame(hwnd);
        let preflight_started = Instant::now();
        let preflight_before = SessionEndpoint::capture();
        let selection_label_before = desktop.text(hwnd, fixture_pid, LIST_LABEL_ID);
        let selection_paint_before = desktop.paint_progress_snapshot(
            hwnd, fixture_pid, "sequential_owner_requests_before_first_original_ipc_frame",
        );
        let selection_frame = good(
            &runtime,
            json!({"action":"capture","sessionId":id,"windowHandleHash":hash,"includePixels":true}),
        );
        assert_eq!(selection_frame["data"]["visualChangeObserved"], json!(true));
        let selection_geometry = desktop.frame_geometry(hwnd, fixture_pid);
        let selection_paint_after_first = desktop.paint_progress_snapshot(
            hwnd, fixture_pid, "sequential_owner_requests_after_first_original_ipc_frame",
        );
        // Keep the first frame. A mismatch here predates the missing-item search.
        let selection_baseline = good(
            &runtime,
            json!({"action":"capture","sessionId":id,"windowHandleHash":hash,"includePixels":true}),
        );
        let baseline_geometry = desktop.frame_geometry(hwnd, fixture_pid);
        let baseline_state = desktop.list_state(hwnd, fixture_pid);
        let preflight_after = SessionEndpoint::capture();
        let preflight_elapsed = preflight_started.elapsed().as_millis();
        let selection_pixels = decode_frame(&selection_frame);
        let baseline_pixels = decode_frame(&selection_baseline);
        let mut selection_preflight = capture_frame_comparison(
            &selection_frame, &selection_pixels, &selection_baseline, &baseline_pixels,
        );
        selection_preflight["fixtureRegions"] = fixture_region_comparison(
            &selection_frame, &selection_pixels, selection_geometry,
            &selection_baseline, &baseline_pixels, baseline_geometry,
        );
        selection_preflight["session"] = session_stage_observation(
            "before_missing_selection", preflight_elapsed, preflight_before, preflight_after,
        );
        selection_preflight["selectionStateBefore"] = json!(selection_after);
        selection_preflight["selectionStateAfter"] = json!(baseline_state);
        selection_preflight["missingSelectionAttempted"] = json!(false);
        selection_preflight["labelTextBefore"] = json!(selection_label_before);
        selection_preflight["labelTextAfter"] = json!(desktop.text(hwnd, fixture_pid, LIST_LABEL_ID));
        selection_preflight["fixturePaintBeforePair"] = selection_paint_before;
        selection_preflight["fixturePaintAfterFirstCapture"] = selection_paint_after_first;
        selection_preflight["fixturePaintAfterPair"] = desktop.paint_progress_after_pair(hwnd, fixture_pid);
        println!("owned-selection-preflight-frame-comparison={selection_preflight}");
        assert_eq!(baseline_state, selection_after);
        assert_eq!(
            selection_baseline["data"]["visualChangeObserved"], selection_preflight["decodedFrameChanged"],
            "Selection preflight disagrees with decoded frames: {selection_preflight}",
        );
        assert_eq!(
            selection_preflight["decodedFrameChanged"], false,
            "Frame changed before missing-item search: {selection_preflight}",
        );
        let selection_foreground_before = unsafe { GetForegroundWindow() };
        let selection_cursor_before = sample_physical_cursor();
        let missing_selection = call(
            &runtime,
            json!({
                "action":"interact","sessionId":id,"windowHandleHash":hash,
                "operation":"select","selectors":list_selectors,"text":"Item 0"
            }),
        );
        assert_eq!(missing_selection["ok"], json!(false));
        assert_eq!(
            missing_selection["error"]["code"],
            json!("target_not_found")
        );
        assert_eq!(missing_selection["evidence"]["dispatched"], json!(false));
        assert_eq!(
            missing_selection["evidence"]["dispatchPrimitiveAttempts"],
            json!(0)
        );
        assert_eq!(
            missing_selection["evidence"]["workerResult"]["selectionMatchMode"],
            json!("container-exact-name")
        );
        assert_eq!(
            missing_selection["evidence"]["workerResult"]["selectionSearchScope"],
            json!("descendants")
        );
        let selection_after_missing = desktop.list_state(hwnd, fixture_pid);
        assert_eq!(selection_after_missing, selection_after);
        let missing_selection_stable = good(
            &runtime,
            json!({"action":"capture","sessionId":id,"windowHandleHash":hash,"includePixels":true}),
        );
        let missing_selection_geometry = desktop.frame_geometry(hwnd, fixture_pid);
        let missing_selection_pixels = decode_frame(&missing_selection_stable);
        let mut missing_selection_frame_comparison = capture_frame_comparison(
            &selection_baseline, &baseline_pixels, &missing_selection_stable, &missing_selection_pixels,
        );
        let selection_foreground_after = unsafe { GetForegroundWindow() };
        let selection_cursor_after = sample_physical_cursor();
        missing_selection_frame_comparison["fixtureRegions"] = fixture_region_comparison(
            &selection_baseline, &baseline_pixels, baseline_geometry,
            &missing_selection_stable, &missing_selection_pixels, missing_selection_geometry,
        );
        missing_selection_frame_comparison["fixturePaintAfterPair"] =
            desktop.paint_progress_after_pair(hwnd, fixture_pid);
        missing_selection_frame_comparison["selectionStateBefore"] =
            json!([selection_after.0, selection_after.1]);
        missing_selection_frame_comparison["selectionStateAfter"] =
            json!([selection_after_missing.0, selection_after_missing.1]);
        missing_selection_frame_comparison["rejection"] = semantic_evidence(&missing_selection);
        missing_selection_frame_comparison["foregroundBefore"] =
            json!(selection_foreground_before.0 as isize);
        missing_selection_frame_comparison["foregroundAfter"] =
            json!(selection_foreground_after.0 as isize);
        missing_selection_frame_comparison["cursorBefore"] =
            json!([selection_cursor_before.x, selection_cursor_before.y]);
        missing_selection_frame_comparison["cursorAfter"] =
            json!([selection_cursor_after.x, selection_cursor_after.y]);
        println!("owned-missing-selection-frame-comparison={missing_selection_frame_comparison}");
        assert_eq!(
            missing_selection_stable["data"]["visualChangeObserved"],
            missing_selection_frame_comparison["decodedFrameChanged"],
            "Missing-selection observation must match independently decoded frames: {missing_selection_frame_comparison}",
        );
        assert_eq!(
            missing_selection_stable["data"]["visualChangeObserved"],
            json!(false),
            "Frames differ across missing-item search: {missing_selection_frame_comparison}",
        );
        record_session_stage("before_scroll", session_trace_started, &mut session_trace_previous);
        let scrolled = good(
            &runtime,
            json!({
                "action":"interact","sessionId":id,"windowHandleHash":hash,
                "operation":"scroll","selectors":list_selectors,"direction":"down","units":2
            }),
        );
        record_session_stage("after_scroll_reply", session_trace_started, &mut session_trace_previous);
        assert_eq!(scrolled["data"]["dispatched"], json!(true));
        assert_eq!(scrolled["data"]["verified"], json!(false));
        let scroll_after = desktop.list_state(hwnd, fixture_pid);
        assert!(
            scroll_after.1 > selection_after.1,
            "Expected downward scroll: before={selection_after:?}, after={scroll_after:?}"
        );
        assert_eq!(scroll_after.0, SELECTED_INDEX);

        record_session_stage("after_scroll_state_readback", session_trace_started, &mut session_trace_previous);
        // Only the list scrolled. Avoid invalidating the label and unrelated controls.
        assert_eq!(
            read_message(hwnd, PREPARE_FRAME_MESSAGE, WPARAM(LIST_ID as usize), LPARAM(0)),
            1,
            "Owned list redraw and owner-thread GDI flush must acknowledge after scroll.",
        );
        record_session_stage("after_semantic_frame_prepare", session_trace_started, &mut session_trace_previous);
        let semantic_frame = good(
            &runtime,
            json!({"action":"capture","sessionId":id,"windowHandleHash":hash,"includePixels":true}),
        );
        record_session_stage("after_semantic_capture_reply", session_trace_started, &mut session_trace_previous);
        assert_eq!(semantic_frame["data"]["visualChangeObserved"], json!(true));
        let semantic_geometry = desktop.frame_geometry(hwnd, fixture_pid);
        record_session_stage("after_semantic_geometry_readback", session_trace_started, &mut session_trace_previous);
        // Check the prior operation's frame before any read-only rejection.
        // Both the preflight and the later rejection retain exact whole-frame equality.
        let read_only_preflight = good(
            &runtime,
            json!({"action":"capture","sessionId":id,"windowHandleHash":hash,"includePixels":true}),
        );
        record_session_stage("after_capture_only_preflight_reply", session_trace_started, &mut session_trace_previous);
        let read_only_preflight_geometry = desktop.frame_geometry(hwnd, fixture_pid);
        record_session_stage("after_preflight_geometry_readback", session_trace_started, &mut session_trace_previous);
        let semantic_preflight_pixels = decode_frame(&semantic_frame);
        let read_only_preflight_pixels = decode_frame(&read_only_preflight);
        let mut read_only_preflight_comparison = capture_frame_comparison(
            &semantic_frame, &semantic_preflight_pixels,
            &read_only_preflight, &read_only_preflight_pixels,
        );
        read_only_preflight_comparison["fixtureRegions"] = fixture_region_comparison(
            &semantic_frame, &semantic_preflight_pixels, semantic_geometry,
            &read_only_preflight, &read_only_preflight_pixels, read_only_preflight_geometry,
        );
        read_only_preflight_comparison["readOnlyRejectionAttempted"] = json!(false);
        read_only_preflight_comparison["observationStage"] = json!("before_read_only_rejection");
        read_only_preflight_comparison["postScrollRedrawTarget"] = json!("listWindow");
        read_only_preflight_comparison["fixturePaintAfterPair"] =
            desktop.paint_progress_after_pair(hwnd, fixture_pid);
        println!("owned-read-only-preflight-frame-comparison={read_only_preflight_comparison}");
        assert_eq!(
            read_only_preflight["data"]["visualChangeObserved"],
            read_only_preflight_comparison["decodedFrameChanged"],
            "Preflight observation must match independently decoded frames: {read_only_preflight_comparison}",
        );
        assert_eq!(
            read_only_preflight_comparison["decodedFrameChanged"],
            json!(false),
            "Prior-operation frame changed before read-only rejection: {read_only_preflight_comparison}",
        );
        let read_only_baseline = read_only_preflight;
        let read_only_baseline_geometry = read_only_preflight_geometry;
        let read_only_before = desktop.text(hwnd, fixture_pid, READ_ONLY_ID);
        assert_eq!(read_only_before, READ_ONLY_VALUE);
        record_session_stage("before_read_only_rejection", session_trace_started, &mut session_trace_previous);
        let read_only_failure = call(
            &runtime,
            json!({
                "action":"interact","sessionId":id,"windowHandleHash":hash,
                "operation":"setValue","text":EDIT_VALUE,
                "selectors":{"controlType":"Edit","automationId":READ_ONLY_ID.to_string()}
            }),
        );
        record_session_stage("after_read_only_rejection_reply", session_trace_started, &mut session_trace_previous);
        assert_eq!(read_only_failure["ok"], json!(false));
        assert_eq!(
            read_only_failure["error"]["code"],
            json!("intrusive_fallback_required")
        );
        assert_eq!(read_only_failure["evidence"]["dispatched"], json!(false));
        assert_eq!(
            read_only_failure["evidence"]["dispatchPrimitiveAttempts"],
            json!(0)
        );
        let read_only_after = desktop.text(hwnd, fixture_pid, READ_ONLY_ID);
        assert_eq!(read_only_after, read_only_before);
        let failed_semantic_stable = good(
            &runtime,
            json!({"action":"capture","sessionId":id,"windowHandleHash":hash,"includePixels":true}),
        );
        record_session_stage("after_read_only_capture_reply", session_trace_started, &mut session_trace_previous);
        let failed_semantic_geometry = desktop.frame_geometry(hwnd, fixture_pid);
        let read_only_baseline_pixels = decode_frame(&read_only_baseline);
        let failed_semantic_pixels = decode_frame(&failed_semantic_stable);
        let mut read_only_frame_comparison = capture_frame_comparison(
            &read_only_baseline, &read_only_baseline_pixels,
            &failed_semantic_stable, &failed_semantic_pixels,
        );
        let read_only_scroll_after = desktop.list_state(hwnd, fixture_pid);
        let read_only_details = json!({
            "beforeRoute":read_only_baseline["data"]["captureRoute"],
            "afterRoute":failed_semantic_stable["data"]["captureRoute"],
            "decodedDimensions":{"width":read_only_baseline_pixels.width,"height":read_only_baseline_pixels.height},
            "decodedRgbaByteCount":read_only_baseline_pixels.rgba.len(),
            "fixtureRegions":fixture_region_comparison(
                &read_only_baseline, &read_only_baseline_pixels, read_only_baseline_geometry,
                &failed_semantic_stable, &failed_semantic_pixels, failed_semantic_geometry,
            ),
            "fixturePaintAfterPair":desktop.paint_progress_after_pair(hwnd, fixture_pid),
            "scrollStateBefore":[scroll_after.0,scroll_after.1],
            "scrollStateAfter":[read_only_scroll_after.0,read_only_scroll_after.1],
            "readOnlyValuePreserved":read_only_before == read_only_after,
            "rejection":semantic_evidence(&read_only_failure),
            "strictSessionAcceptancePerformed":false,
            "realApplicationAcceptancePerformed":false,
        });
        read_only_frame_comparison.as_object_mut().unwrap().extend(
            read_only_details.as_object().unwrap().clone(),
        );
        println!("owned-read-only-frame-comparison={read_only_frame_comparison}");
        assert_eq!(
            (read_only_baseline_pixels.width, read_only_baseline_pixels.height),
            (failed_semantic_pixels.width, failed_semantic_pixels.height),
            "Owned read-only rejection must not resize its fixture frame: {read_only_frame_comparison}",
        );
        assert_eq!(
            failed_semantic_stable["data"]["visualChangeObserved"],
            read_only_frame_comparison["rawPixelsChanged"],
            "Frame-hash observation must match independently decoded pixels: {read_only_frame_comparison}",
        );
        assert_eq!(
            failed_semantic_stable["data"]["visualChangeObserved"],
            json!(false),
            "Frames differ across read-only rejection: {read_only_frame_comparison}",
        );
        let direct_found = good(
            &runtime,
            json!({
                "action":"find","sessionId":id,"windowHandleHash":hash,
                "selectors":{"controlType":"ListItem","name":"Item 03"}
            }),
        );
        let direct_selected = good(
            &runtime,
            json!({
                "action":"interact","sessionId":id,"windowHandleHash":hash,
                "operation":"select","text":"Item 03","selectors":{
                    "controlType":"ListItem","name":"Item 03",
                    "runtimeIdHash":direct_found["data"]["workerResult"]["target"]["runtimeIdHash"]
                }
            }),
        );
        assert_eq!(direct_selected["data"]["dispatched"], json!(true));
        assert_eq!(direct_selected["data"]["verified"], json!(false));
        assert_eq!(
            direct_selected["data"]["workerResult"]["selectionMatchMode"],
            json!("direct-target")
        );
        assert_eq!(
            direct_selected["data"]["workerResult"]["selectionSearchScope"],
            json!("element")
        );
        let direct_selection_after = desktop.list_state(hwnd, fixture_pid);
        assert_eq!(direct_selection_after.0, 3);
        let direct_selection_frame = good(
            &runtime,
            json!({"action":"capture","sessionId":id,"windowHandleHash":hash}),
        );
        assert_eq!(
            direct_selection_frame["data"]["observationCompleted"],
            json!(true)
        );
        assert!(direct_selection_frame["data"]["visualChangeObserved"].is_boolean());
        record_session_stage("before_cleanup", session_trace_started, &mut session_trace_previous);
        desktop.close();
        record_session_stage("after_fixture_desktop_handle_close", session_trace_started, &mut session_trace_previous);
        let closed = session.close();
        record_session_stage("after_owned_session_close", session_trace_started, &mut session_trace_previous);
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
        assert_eq!(closed["data"]["workerReady"], json!(false));
        assert_eq!(closed["data"]["workerProcessAlive"], json!(false));
        let foreground_after = unsafe { GetForegroundWindow() }.0 as isize;
        let cursor_after = sample_physical_cursor();
        let mut semantic_checks = json!({
            "generalFindWindowRootName":root_found["data"]["workerResult"]["target"]["name"],
            "generalFindWindowRootObserved":root_found["data"]["workerResult"]["target"]["windowHandleHash"] == json!(hash),
            "setValue":semantic_evidence(&set_value),
            "setValueObservedText":written_value,
            "setValueChangeObserved":initial_value != written_value,
            "setValueExpectedResultVerified":written_value == EDIT_VALUE,
            "clearValue":semantic_evidence(&clear_value),
            "clearValueChangeObserved":written_value != cleared_value,
            "clearValueExpectedResultVerified":cleared_value.is_empty(),
            "select":semantic_evidence(&selected),
            "selectionContainerName":list_found["data"]["workerResult"]["target"]["name"],
            "selectionMatchMode":selected["data"]["workerResult"]["selectionMatchMode"],
            "selectionSearchScope":selected["data"]["workerResult"]["selectionSearchScope"],
            "selectionIndexBefore":selection_before.0,"selectionIndexAfter":selection_after.0,
            "selectionChangeObserved":selection_before.0 != selection_after.0,
            "selectionExpectedResultVerified":selection_after.0 == SELECTED_INDEX,
            "selectionFrameChangeObserved":selection_frame["data"]["visualChangeObserved"],
            "missingSelection":semantic_evidence(&missing_selection),
            "missingSelectionCode":missing_selection["error"]["code"],
            "missingSelectionMatchMode":missing_selection["evidence"]["workerResult"]["selectionMatchMode"],
            "missingSelectionSearchScope":missing_selection["evidence"]["workerResult"]["selectionSearchScope"],
            "missingSelectionIndexAfter":selection_after_missing.0,
            "missingSelectionPreservedState":selection_after_missing == selection_after,
            "missingSelectionStableFrameChangeObserved":missing_selection_stable["data"]["visualChangeObserved"],
            "scroll":semantic_evidence(&scrolled),
            "scrollTopIndexBefore":selection_after.1,"scrollTopIndexAfter":scroll_after.1,
            "scrollChangeObserved":selection_after.1 != scroll_after.1,
            "scrollExpectedDirectionVerified":scroll_after.1 > selection_after.1,
            "semanticFrameChangeObserved":semantic_frame["data"]["visualChangeObserved"],
            "readOnlyFailure":semantic_evidence(&read_only_failure),
            "readOnlyFailureCode":read_only_failure["error"]["code"],
            "readOnlyValuePreserved":read_only_before == read_only_after,
            "failedSemanticStableFrameChangeObserved":failed_semantic_stable["data"]["visualChangeObserved"],
            "directSelect":semantic_evidence(&direct_selected),
            "directSelectionMatchMode":direct_selected["data"]["workerResult"]["selectionMatchMode"],
            "directSelectionSearchScope":direct_selected["data"]["workerResult"]["selectionSearchScope"],
            "directSelectionIndexAfter":direct_selection_after.0,
            "directSelectionExpectedResultVerified":direct_selection_after.0 == 3,
            "directSelectionFrameChangeObserved":direct_selection_frame["data"]["visualChangeObserved"],
        });
        semantic_checks["readOnlyFrameComparison"] = read_only_frame_comparison;
        semantic_checks["readOnlyPreflightFrameComparison"] = read_only_preflight_comparison;
        semantic_checks["missingSelectionFrameComparison"] = missing_selection_frame_comparison;
        semantic_checks["selectionPreflightFrameComparison"] = selection_preflight;
        assert_eq!(
            semantic_checks["semanticFrameChangeObserved"],
            json!(true),
            "Final semantic receipt must retain the original post-scroll frame observation.",
        );
        let mut wake_checks = json!({
            "explicitCaptureReceipt":explicit_wake_receipt,
            "fixtureMinimizeCallIssued":true,
            "fixtureMinimizePreviouslyVisible":explicit_minimize_visible_before,
            "fixtureMinimizedObserved":explicit_minimized["minimized"],
            "captureSucceeded":wake_succeeded,
            "failureCode":explicit_wake["error"]["code"],
            "minimizedStrategy":wake_data["minimizedStrategy"],
            "minimizedWakeAttempted":wake_data["minimizedWakeAttempted"],
            "minimizedWakeApplied":wake_data["minimizedWakeApplied"],
            "windowMinimizedBefore":wake_data["windowMinimizedBefore"],
            "windowMinimizedAfter":wake_data["windowMinimizedAfter"],
            "windowStateChanged":wake_data["windowStateChanged"],
            "windowRestoreExpectedResultVerified":worker_restored["minimized"] == json!(false),
            "wakeForegroundPreserved":wake_data["wakeForegroundPreserved"],
            "zOrderLowered":wake_data["zOrderLowered"],
            "wakeZOrderAtBottom":wake_data["wakeZOrderAtBottom"],
            "wakeZOrderAboveShell":wake_data["wakeZOrderAboveShell"],
            "wakeZOrderBoundary":wake_data["wakeZOrderBoundary"],
            "wakeSettledZOrder":wake_data["wakeSettledZOrder"],
            "wakeSettledMinimized":wake_data["wakeSettledMinimized"],
            "wakeZOrderObservationScope":wake_data["wakeZOrderObservationScope"],
            "zOrderBottomReadbackExpectedResultVerified":wake_bottom_readback == hwnd
                && wake_info.dwExStyle.0 & WS_EX_TOPMOST.0 == 0,
            "captureAttempted":wake_data["captureAttempted"],
            "captureProduced":wake_data["captureProduced"],
            "captureReliable":wake_data["captureReliable"],
            "captureRoute":wake_data["captureRoute"],
            "explicitFrameExpectedMarkerVerified":explicit_wake_green.map(|count| count > 32),
            "workerBackgroundSafe":wake_data["workerBackgroundSafe"],
            "backgroundSafe":wake_data["backgroundSafe"],
            "foregroundPreserved":wake_data["foregroundPreserved"],
            "cursorPreserved":wake_data["cursorPreserved"],
            "baselineReset":wake_data["baselineReset"],
            "followupBaselineStatus":wake_followup["data"]["observationStatus"],
            "followupVisualChangeObserved":wake_followup["data"]["visualChangeObserved"],
            "followupExpectedMarkerVerified":wake_followup_green > 32,
            "lastOperationStateRetained":true,
        });
        let rejected_wake_checks = json!({
            "captureReceipt":rejected_wake_receipt,
            "fixtureBottomRejectionEnabled":true,
            "fixtureInitialBottomReadbackVerified":rejected_initial_bottom != hwnd,
            "fixtureMinimizePreviouslyVisible":rejected_minimize_visible_before,
            "fixtureMinimizedObserved":rejected_minimized["minimized"],
            "failureCode":rejected_wake["error"]["code"],
            "minimizedWakeApplied":rejected_data["minimizedWakeApplied"],
            "windowStateChanged":rejected_data["windowStateChanged"],
            "windowRestoreExpectedResultVerified":rejected_restored["minimized"] == json!(false),
            "zOrderLowered":rejected_data["zOrderLowered"],
            "wakeZOrderAtBottom":rejected_data["wakeZOrderAtBottom"],
            "wakeZOrderAboveShell":rejected_data["wakeZOrderAboveShell"],
            "wakeZOrderBoundary":rejected_data["wakeZOrderBoundary"],
            "zOrderBottomRejectionReadbackVerified":rejected_bottom_readback != hwnd,
            "wakeError":rejected_data["wakeError"],
            "wakeForegroundPreserved":rejected_data["wakeForegroundPreserved"],
            "captureAttempted":rejected_data["captureAttempted"],
            "captureProduced":rejected_data["captureProduced"],
            "captureReliable":rejected_data["captureReliable"],
            "backgroundSafe":rejected_data["backgroundSafe"],
            "foregroundPreserved":rejected_data["foregroundPreserved"],
            "cursorPreserved":rejected_data["cursorPreserved"],
            "baselineReset":rejected_data["baselineReset"],
            "followupBaselineStatus":rejected_recovery["data"]["observationStatus"],
            "lastOperationStateRetained":true,
        });
        let mut rejected_wake_checks = rejected_wake_checks;
        for key in [
            "wakeCapturePolicy", "wakeCaptureAdmitted", "ownedWakeDesktopChecks", "wakeCursorPreserved",
            "wakeTargetIdentityScope", "wakeTargetIdentityPhase", "wakeTargetIdentityMatched",
            "postWakeWindowIdentityVerified",
        ] {
            wake_checks[key] = wake_data[key].clone();
            rejected_wake_checks[key] = rejected_data[key].clone();
        }
        wake_checks["rejectedZOrderChecks"] = rejected_wake_checks;
        let mut acceptance = json!({
                "workerReadyObserved":started["data"]["workerReady"],
                "workerDesktopVerified":started["data"]["workerDesktopVerified"],
                "processResumeAcknowledged":launched["data"]["processResumeAcknowledged"],
                "interactionDispatched":invoked["data"]["dispatched"],"providerVerified":invoked["data"]["verified"],
                "expectedTitleObserved":receipt["expectedTitleObserved"],
                "expectedMarkerResultVerified":readback["expectedMarkerResultVerified"],
                "redMarkerPixels":red,"greenMarkerPixels":green,
                "captureRoute":second["data"]["workerNativeRoute"],
                "captureFrameByteBudget":second["data"]["workerResult"]["captureFrameByteBudget"],
                "captureFrameByteCount":second["data"]["workerResult"]["captureFrameByteCount"],
                "wgcError":second["data"]["workerResult"]["wgcError"],
                "visualChangeObserved":second["data"]["workerResult"]["visualChangeObserved"],
                "stableFrameChangeObserved":stable["data"]["visualChangeObserved"],
                "fixtureMinimizeCallIssued":true,"fixtureMinimizePreviouslyVisible":minimized_visible_before,
                "fixtureMinimizedObserved":minimized["minimized"],
                "failedCaptureCode":failed_capture["error"]["code"],
                "failedCaptureBaselineReset":failed_capture_evidence["baselineReset"],
                "failedCaptureWindowStateChanged":failed_capture_evidence["workerResult"]["windowStateChanged"],
                "fixtureRestoreCallIssued":true,"fixtureRestorePreviouslyVisible":restored_visible_before,
                "fixtureRestoredObserved":restored["minimized"] == json!(false),
                "recoveryBaselineStatus":recovered["data"]["observationStatus"],
                "recoveryVisualChangeObserved":recovered["data"]["visualChangeObserved"],
                "recoveryStableFrameChangeObserved":recovery_stable["data"]["visualChangeObserved"],
                "recoveryGreenMarkerPixels":recovery_green,
                "semanticChecks":semantic_checks,
                "isolatedWakeChecks":wake_checks,
                "workerSessionObservation":invoked["data"]["workerResult"]["sessionObservationReason"],
                "foregroundBefore":foreground_before,"foregroundAfter":foreground_after,
                "cursorBefore":[cursor_before.x,cursor_before.y],"cursorAfter":[cursor_after.x,cursor_after.y],
                "workerExitObserved":closed["data"]["workerCleanup"]["workerExitObserved"],
                "workerIoReleased":closed["data"]["workerCleanup"]["workerIoReleased"],
                "systemInputDispatched":false,"desktopSwitchAttempted":false,
                "strictSessionAcceptancePerformed":false,"realApplicationAcceptancePerformed":false
            });
        acceptance["fixtureFramePreparation"] = json!({
            "method":"RedrawWindow","apiAcknowledged":true,
            "beforeBaselineCaptures":5,"afterStableOrRejectedCaptures":0,
            "postScrollRedrawTarget":"listWindow",
            "scope":"owned-fixture-only",
        });
        acceptance["cursorCoordinateUnits"] = json!("physical_pixels");
        acceptance["cursorSampleDpiAwareness"] = json!("per_monitor_v2");
        acceptance["cursorSamplingApi"] = json!("GetPhysicalCursorPos");
        acceptance["stableFrameComparison"] = stable_frame_comparison;
        acceptance["printWindowWorker"] =
            second["data"]["workerResult"]["printWindowWorker"].clone();
        println!("owned-worker-ipc-acceptance={acceptance}");
        assert_eq!(foreground_before, foreground_after);
        assert_eq!(
            (cursor_before.x, cursor_before.y),
            (cursor_after.x, cursor_after.y)
        );
    }

    fn sample_physical_cursor() -> POINT {
        // Keep both independent endpoints in PMv2 physical pixels, then restore the host.
        let previous = unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
        };
        assert!(!previous.0.is_null(), "independent cursor DPI entry failed");
        let mut point = POINT::default();
        let read = unsafe { GetPhysicalCursorPos(&mut point) };
        let restored = unsafe { SetThreadDpiAwarenessContext(previous) };
        assert!(!restored.0.is_null(), "independent cursor DPI restoration failed");
        assert!(unsafe {
            AreDpiAwarenessContextsEqual(GetThreadDpiAwarenessContext(), previous)
        }.as_bool(), "independent cursor sampling did not restore its host context");
        read.unwrap();
        point
    }

    pub(super) fn cursor_fixture() {
        struct HostDpi {
            previous: DPI_AWARENESS_CONTEXT,
            restore_pending: bool,
        }
        impl HostDpi {
            fn restore(mut self) {
                self.restore_pending = false;
                assert!(!unsafe { SetThreadDpiAwarenessContext(self.previous) }.0.is_null());
            }
        }
        impl Drop for HostDpi {
            fn drop(&mut self) {
                if self.restore_pending {
                    let _ = unsafe { SetThreadDpiAwarenessContext(self.previous) };
                }
            }
        }
        let foreground_before = unsafe { GetForegroundWindow() };
        assert!(!foreground_before.0.is_null(), "cursor fixture foreground sample unavailable");
        let previous = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_UNAWARE) };
        assert!(!previous.0.is_null());
        let host = HostDpi { previous, restore_pending: true };
        let first = sample_physical_cursor();
        assert!(unsafe {
            AreDpiAwarenessContextsEqual(GetThreadDpiAwarenessContext(), DPI_AWARENESS_CONTEXT_UNAWARE)
        }.as_bool());
        assert!(!unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
        }.0.is_null());
        let second = sample_physical_cursor();
        assert!(unsafe {
            AreDpiAwarenessContextsEqual(
                GetThreadDpiAwarenessContext(), DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            )
        }.as_bool());
        host.restore();
        assert!(unsafe {
            AreDpiAwarenessContextsEqual(GetThreadDpiAwarenessContext(), previous)
        }.as_bool());
        let foreground_after = unsafe { GetForegroundWindow() };
        println!("owned-cursor-fixture={}", json!({
            "fixtureVersion":env!("CARGO_PKG_VERSION"),
            "cursorBefore":[first.x,first.y],"cursorAfter":[second.x,second.y],
            "cursorCoordinateUnits":"physical_pixels","cursorSampleDpiAwareness":"per_monitor_v2",
            "cursorSamplingApi":"GetPhysicalCursorPos","hostDpiRestored":true,
            "foregroundPreserved":foreground_before == foreground_after,
            "cursorPreserved":(first.x,first.y) == (second.x,second.y),
            "nativeInputDispatched":false,"foregroundSwitchAttempted":false,
            "strictSessionAcceptancePerformed":false,"realApplicationAcceptancePerformed":false,
        }));
        assert_eq!(foreground_before, foreground_after);
        assert_eq!((first.x, first.y), (second.x, second.y));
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
        // This cooperative fixture owns its drawing thread. A pre-capture flush
        // does not cover later paints initiated while PrintWindow is running.
        // Keep those draws unbatched for the strict original-frame comparisons.
        let original_batch_limit = unsafe { GdiGetBatchLimit() };
        assert_ne!(original_batch_limit, 0);
        let batch_limit = if std::env::args().any(|arg| arg == "--batched-fixture-draws") {
            original_batch_limit
        } else {
            1
        };
        assert_ne!(unsafe { GdiSetBatchLimit(batch_limit) }, 0);
        assert_eq!(unsafe { GdiGetBatchLimit() }, batch_limit);
        FIXTURE_PAINT_PROGRESS.with(|progress| {
            progress.borrow_mut().original_gdi_batch_limit = original_batch_limit;
        });
        static CLICKED_STATE: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);
        static REJECT_BOTTOM: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);
        unsafe extern "system" fn proc(
            hwnd: HWND,
            message: u32,
            wp: WPARAM,
            lp: LPARAM,
        ) -> LRESULT {
            if message == READ_PAINT_PROGRESS_MESSAGE {
                return LRESULT(FIXTURE_PAINT_PROGRESS.with(|progress| {
                    let progress = progress.borrow();
                    match wp.0 {
                        1..=6 => progress.callbacks[(wp.0 - 1) / 2][(wp.0 - 1) % 2] as isize,
                        7 => (unsafe { GetCurrentThreadId() }) as isize,
                        8 => progress.explicit_flush_attempts as isize,
                        9 => progress.explicit_flush_acknowledgements as isize,
                        10..=15 => progress.label_callbacks[(wp.0 - 10) / 2][(wp.0 - 10) % 2] as isize,
                        16 => (unsafe { GdiGetBatchLimit() }) as isize,
                        17 => progress.original_gdi_batch_limit as isize,
                        _ => -1,
                    }
                }));
            }
            if message == WM_PRINT {
                record_fixture_paint_callback(message, false);
                let result = unsafe { DefWindowProcW(hwnd, message, wp, lp) };
                record_fixture_paint_callback(message, true);
                return result;
            }
            if message == PREPARE_FRAME_MESSAGE {
                let target = match wp.0 {
                    0 => hwnd,
                    id if id == LIST_ID as usize => {
                        let Ok(list) = (unsafe { GetDlgItem(Some(hwnd), LIST_ID) }) else {
                            return LRESULT(0);
                        };
                        list
                    }
                    _ => return LRESULT(0),
                };
                let redrawn = unsafe {
                    RedrawWindow(
                        Some(target), None, None,
                        RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW,
                    )
                }.as_bool();
                if !redrawn {
                    return LRESULT(0);
                }
                return LRESULT(if flush_fixture_paint_batch() { 1 } else { 0 });
            }
            if message == REJECT_BOTTOM_MESSAGE {
                REJECT_BOTTOM.store(wp.0 != 0, std::sync::atomic::Ordering::Release);
                return LRESULT(1);
            }
            if message == WM_WINDOWPOSCHANGING
                && REJECT_BOTTOM.load(std::sync::atomic::Ordering::Acquire)
            {
                let position = unsafe { &mut *(lp.0 as *mut WINDOWPOS) };
                if position.hwndInsertAfter == HWND_BOTTOM && position.flags.0 & SWP_NOZORDER.0 == 0 {
                    position.flags |= SWP_NOZORDER;
                    return LRESULT(0);
                }
            }
            if message == WM_COMMAND && wp.0 & 0xffff == 77 {
                CLICKED_STATE.store(true, std::sync::atomic::Ordering::Release);
                let title: Vec<u16> = CLICKED.encode_utf16().chain(Some(0)).collect();
                let _ = unsafe { SetWindowTextW(hwnd, PCWSTR(title.as_ptr())) };
                let _ = unsafe { InvalidateRect(Some(hwnd), None, true) };
                return LRESULT(0);
            }
            if matches!(message, WM_PAINT | WM_PRINTCLIENT) {
                record_fixture_paint_callback(message, false);
                let mut paint = PAINTSTRUCT::default();
                let dc = if message == WM_PAINT {
                    unsafe { BeginPaint(hwnd, &mut paint) }
                } else {
                    HDC(wp.0 as *mut core::ffi::c_void)
                };
                let mut client = RECT::default();
                if unsafe { GetClientRect(hwnd, &mut client) }.is_ok() {
                    let _ = unsafe { FillRect(dc, &client, GetSysColorBrush(COLOR_WINDOW)) };
                }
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
                if message == WM_PAINT {
                    let _ = unsafe { EndPaint(hwnd, &paint) };
                }
                record_fixture_paint_callback(message, true);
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
            hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as isize as *mut _),
            ..Default::default()
        };
        assert_ne!(unsafe { RegisterClassW(&wnd) }, 0);
        let anchor_class: Vec<u16> = "STATIC".encode_utf16().chain(Some(0)).collect();
        let anchor_title: Vec<u16> = "Wcm owned Z-order anchor".encode_utf16().chain(Some(0)).collect();
        // An unowned top-level window provides a stable bottom comparison.
        // Both visible windows remain confined to this non-input desktop.
        let anchor = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE,
                PCWSTR(anchor_class.as_ptr()),
                PCWSTR(anchor_title.as_ptr()),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                64,
                64,
                None,
                None,
                None,
                None,
            )
        }
        .unwrap();
        let _ = unsafe { ShowWindow(anchor, SW_SHOWNOACTIVATE) };
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE,
                PCWSTR(class.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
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
        if std::env::args().nth(2).as_deref() == Some("--checkbox") {
            unsafe {
                CreateWindowExW(
                    WS_EX_NOACTIVATE, PCWSTR(class.as_ptr()), windows::core::w!("Toggle marker"),
                    WS_CHILD | WS_VISIBLE | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
                    16, 16, 144, 28, Some(hwnd), Some(HMENU(CHECKBOX_ID as usize as *mut _)), None, None,
                )
            }.unwrap();
        }
        let title: Vec<u16> = "Commit marker".encode_utf16().chain(Some(0)).collect();
        let button = unsafe {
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
        // Keep the native BUTTON and its UIA Invoke semantics, but remove its
        // themed drawing path before the hidden parent is shown. This fixture
        // requires stable, exact PrintWindow frames for unchanged controls.
        unsafe { SetWindowTheme(button, windows::core::w!(""), windows::core::w!("")) }
            .expect("Owned fixture button must use unthemed drawing before display.");
        let edit_class: Vec<u16> = "EDIT".encode_utf16().chain(Some(0)).collect();
        for (id, text, y, extra_style) in [
            (EDIT_ID, EDIT_INITIAL, 88, WINDOW_STYLE(0)),
            (
                READ_ONLY_ID,
                READ_ONLY_VALUE,
                124,
                WINDOW_STYLE(ES_READONLY as u32),
            ),
        ] {
            let text: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
            unsafe {
                CreateWindowExW(
                    WS_EX_NOACTIVATE,
                    PCWSTR(edit_class.as_ptr()),
                    PCWSTR(text.as_ptr()),
                    WS_CHILD | WS_VISIBLE | WS_BORDER | extra_style,
                    16,
                    y,
                    144,
                    28,
                    Some(hwnd),
                    Some(HMENU(id as usize as *mut _)),
                    None,
                    None,
                )
            }
            .unwrap();
        }
        let label_class: Vec<u16> = "STATIC".encode_utf16().chain(Some(0)).collect();
        let list_name: Vec<u16> = LIST_NAME.encode_utf16().chain(Some(0)).collect();
        let label = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE,
                PCWSTR(label_class.as_ptr()),
                PCWSTR(list_name.as_ptr()),
                WS_CHILD | WS_VISIBLE,
                180,
                60,
                140,
                12,
                Some(hwnd),
                Some(HMENU(LIST_LABEL_ID as usize as *mut _)),
                None,
                None,
            )
        }
        .unwrap();
        unsafe extern "system" fn label_proc(
            hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM, subclass_id: usize, _data: usize,
        ) -> LRESULT {
            let index = match message {
                WM_PAINT => Some(0),
                WM_PRINT => Some(1),
                WM_PRINTCLIENT => Some(2),
                _ => None,
            };
            if let Some(index) = index {
                FIXTURE_PAINT_PROGRESS.with(|progress| {
                    let mut progress = progress.borrow_mut();
                    progress.label_callbacks[index][0] = progress.label_callbacks[index][0].saturating_add(1);
                });
            }
            let result = unsafe { DefSubclassProc(hwnd, message, wp, lp) };
            if let Some(index) = index {
                FIXTURE_PAINT_PROGRESS.with(|progress| {
                    let mut progress = progress.borrow_mut();
                    progress.label_callbacks[index][1] = progress.label_callbacks[index][1].saturating_add(1);
                });
            }
            if message == WM_NCDESTROY {
                let _ = unsafe { RemoveWindowSubclass(hwnd, Some(label_proc), subclass_id) };
            }
            result
        }
        assert!(unsafe { SetWindowSubclass(label, Some(label_proc), LIST_LABEL_ID as usize, 0) }.as_bool());
        let list_class: Vec<u16> = "LISTBOX".encode_utf16().chain(Some(0)).collect();
        let list = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE,
                PCWSTR(list_class.as_ptr()),
                PCWSTR::null(),
                WS_CHILD | WS_VISIBLE | WS_BORDER | WS_VSCROLL | WINDOW_STYLE(LBS_NOTIFY as u32),
                180,
                72,
                140,
                96,
                Some(hwnd),
                Some(HMENU(LIST_ID as usize as *mut _)),
                None,
                None,
            )
        }
        .unwrap();
        for index in 0..40 {
            let text = if index == 0 {
                "Item 02 suffix".to_string()
            } else if index == 39 && std::env::args().any(|arg| arg == "--duplicate-list-item") {
                "Item 01".to_string()
            } else {
                format!("Item {index:02}")
            };
            let text: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
            assert_eq!(
                unsafe {
                    SendMessageW(
                        list,
                        LB_ADDSTRING,
                        None,
                        Some(LPARAM(text.as_ptr() as isize)),
                    )
                }
                .0,
                index
            );
        }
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
