//! Owned Character Map process and independent native state oracle for acceptance.
//! Reads no window text, clipboard, registry, or pre-existing process.

#[cfg(windows)]
mod imp {
    use serde_json::{Value, json};
    use std::mem::size_of;
    use std::thread::sleep;
    use std::time::{Duration, Instant};
    use windows::Win32::Foundation::{
        CloseHandle, FILETIME, HANDLE, HWND, LPARAM, POINT, RECT, WAIT_OBJECT_0, WAIT_TIMEOUT,
        WPARAM,
    };
    use windows::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FIXEDFILEINFO, VerQueryValueW,
    };
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    use windows::Win32::System::Threading::{
        CreateProcessW, GetExitCodeProcess, GetProcessId, GetProcessTimes, PROCESS_CREATION_FLAGS,
        PROCESS_INFORMATION, STARTF_USESHOWWINDOW, STARTUPINFOW, TerminateProcess,
        WaitForSingleObject,
    };
    use windows::Win32::UI::HiDpi::{
        AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT,
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetThreadDpiAwarenessContext,
        SetThreadDpiAwarenessContext,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    use windows::Win32::UI::WindowsAndMessaging::{
        BM_CLICK, BM_GETCHECK, BS_CHECKBOX, BS_TYPEMASK, EnumWindows, GA_ROOT, GWL_STYLE,
        GetAncestor, GetClassNameW, GetDlgCtrlID, GetDlgItem, GetForegroundWindow,
        GetPhysicalCursorPos, GetWindowLongW, GetWindowRect, GetWindowThreadProcessId, HWND_BOTTOM,
        IsIconic, IsWindowVisible, PostMessageW, SMTO_ABORTIFHUNG, SMTO_BLOCK, SW_HIDE,
        SW_SHOWMINNOACTIVE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SendMessageTimeoutW, SetWindowPos, ShowWindow, WM_CLOSE,
    };
    use windows::core::{BOOL, PCWSTR};

    const CHECKBOX_ID: i32 = 119;
    const ADVANCED_CONTROL_ID: i32 = 130;
    const MESSAGE_TIMEOUT_MS: u32 = 250;

    struct ProcessHandle(HANDLE);

    impl Drop for ProcessHandle {
        fn drop(&mut self) {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    struct DpiScope(DPI_AWARENESS_CONTEXT, bool);

    impl DpiScope {
        fn enter() -> Result<Self, String> {
            let previous =
                unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
            if previous.0.is_null() {
                return Err("SetThreadDpiAwarenessContext(PMv2) failed".to_owned());
            }
            let scope = Self(previous, true);
            if !unsafe {
                AreDpiAwarenessContextsEqual(
                    GetThreadDpiAwarenessContext(),
                    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
                )
            }
            .as_bool()
            {
                return Err("PMv2 thread context readback failed".to_owned());
            }
            Ok(scope)
        }
        fn restore(mut self) -> Result<(), String> {
            self.1 = false;
            let acknowledged = !unsafe { SetThreadDpiAwarenessContext(self.0) }.0.is_null();
            let restored =
                unsafe { AreDpiAwarenessContextsEqual(GetThreadDpiAwarenessContext(), self.0) }
                    .as_bool();
            if acknowledged && restored {
                Ok(())
            } else {
                Err(format!(
                    "restore thread DPI failed: acknowledged={acknowledged}, readback={restored}"
                ))
            }
        }
    }

    impl Drop for DpiScope {
        fn drop(&mut self) {
            if self.1 {
                let _ = unsafe { SetThreadDpiAwarenessContext(self.0) };
            }
        }
    }

    fn with_physical<T>(operation: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let scope = DpiScope::enter()?;
        let result = operation();
        let restored = scope.restore();
        match (result, restored) {
            (Ok(value), Ok(())) => Ok(value),
            (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
            (Err(error), Err(restore)) => Err(format!("{error}; {restore}")),
        }
    }

    pub(crate) fn session_snapshot() -> Value {
        let mut snapshot = json!({
            "foregroundHandleHash": null, "foregroundRaw": null, "cursor": null,
            "lastInputTick": null, "threadDpiRestored": false, "errors": [],
        });
        let result = with_physical(|| {
            let foreground = unsafe { GetForegroundWindow() };
            if !foreground.0.is_null() {
                snapshot["foregroundHandleHash"] =
                    json!(wcm_core::providers::hash_handle(foreground.0 as isize));
                snapshot["foregroundRaw"] = json!(foreground.0 as isize);
            }
            let mut cursor = POINT::default();
            match unsafe { GetPhysicalCursorPos(&mut cursor) } {
                Ok(()) => snapshot["cursor"] = json!({"x": cursor.x, "y": cursor.y}),
                Err(error) => {
                    snapshot["errors"] = json!([format!("GetPhysicalCursorPos: {error}")])
                }
            }
            let mut input = LASTINPUTINFO {
                cbSize: size_of::<LASTINPUTINFO>() as u32,
                ..Default::default()
            };
            if unsafe { GetLastInputInfo(&mut input) }.as_bool() {
                snapshot["lastInputTick"] = json!(input.dwTime);
            } else if let Some(errors) = snapshot["errors"].as_array_mut() {
                errors.push(json!("GetLastInputInfo failed"));
            }
            Ok(())
        });
        match result {
            Ok(()) => snapshot["threadDpiRestored"] = json!(true),
            Err(error) => {
                // Coordinates read under an unverified context must not be compared.
                snapshot["cursor"] = Value::Null;
                if let Some(errors) = snapshot["errors"].as_array_mut() {
                    errors.push(json!(error));
                }
            }
        }
        snapshot
    }

    fn creation_time(handle: HANDLE) -> Result<u64, String> {
        let (mut created, mut exit, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        unsafe { GetProcessTimes(handle, &mut created, &mut exit, &mut kernel, &mut user) }
            .map_err(|error| format!("GetProcessTimes: {error}"))?;
        Ok((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
    }

    fn class_name(hwnd: HWND) -> Result<String, String> {
        let mut buffer = [0u16; 256];
        let len = unsafe { GetClassNameW(hwnd, &mut buffer) };
        if len <= 0 {
            return Err("GetClassNameW failed".to_owned());
        }
        Ok(String::from_utf16_lossy(&buffer[..len as usize]))
    }
    fn system_application() -> Result<(Vec<u16>, String), String> {
        let mut directory = vec![0u16; 260];
        let mut len = unsafe { GetSystemDirectoryW(Some(&mut directory)) } as usize;
        if len >= directory.len() && len < 32_768 {
            directory.resize(len + 1, 0);
            len = unsafe { GetSystemDirectoryW(Some(&mut directory)) } as usize;
        }
        if len == 0 || len >= directory.len() {
            return Err("GetSystemDirectoryW failed".to_owned());
        }
        directory.truncate(len);
        directory.extend("\\charmap.exe".encode_utf16());
        let display = String::from_utf16_lossy(&directory);
        directory.push(0);
        Ok((directory, display))
    }

    fn file_version(image: &[u16]) -> Result<String, String> {
        let size = unsafe { GetFileVersionInfoSizeW(PCWSTR(image.as_ptr()), None) };
        if size == 0 || size > 1024 * 1024 {
            return Err(format!(
                "Character Map version resource size is unavailable or over budget: {size}"
            ));
        }
        let mut buffer = vec![0_u8; size as usize];
        unsafe {
            GetFileVersionInfoW(
                PCWSTR(image.as_ptr()),
                None,
                size,
                buffer.as_mut_ptr().cast(),
            )
        }
        .map_err(|error| format!("read Character Map version resource: {error}"))?;
        let mut pointer = std::ptr::null_mut();
        let mut length = 0;
        let root = [92_u16, 0];
        let found = unsafe {
            VerQueryValueW(
                buffer.as_ptr().cast(),
                PCWSTR(root.as_ptr()),
                &mut pointer,
                &mut length,
            )
        }
        .as_bool();
        if !found || pointer.is_null() || (length as usize) < size_of::<VS_FIXEDFILEINFO>() {
            return Err("Character Map fixed version resource was not returned".into());
        }
        let fixed = unsafe { pointer.cast::<VS_FIXEDFILEINFO>().read_unaligned() };
        if fixed.dwSignature != 0xFEEF04BD {
            return Err("Character Map version resource signature differs".into());
        }
        Ok(format!(
            "{}.{}.{}.{}",
            fixed.dwFileVersionMS >> 16,
            fixed.dwFileVersionMS & 0xffff,
            fixed.dwFileVersionLS >> 16,
            fixed.dwFileVersionLS & 0xffff
        ))
    }

    struct WindowSearch {
        pid: u32,
        matches: Vec<HWND>,
        failed: bool,
    }

    unsafe extern "system" fn collect_owned(hwnd: HWND, parameter: LPARAM) -> BOOL {
        // No class or other application data is queried before matching the owned PID.
        let search = unsafe { &mut *(parameter.0 as *mut WindowSearch) };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            if pid == search.pid && class_name(hwnd).is_ok_and(|name| name == "#32770") {
                search.matches.push(hwnd);
            }
        }));
        if result.is_err() {
            search.failed = true;
            return BOOL(0);
        }
        BOOL(1)
    }

    fn physical_bounds(hwnd: HWND) -> Result<Value, String> {
        let mut bounds = RECT::default();
        unsafe { GetWindowRect(hwnd, &mut bounds) }
            .map_err(|error| format!("GetWindowRect: {error}"))?;
        Ok(json!({
            "left": bounds.left, "top": bounds.top,
            "width": i64::from(bounds.right) - i64::from(bounds.left),
            "height": i64::from(bounds.bottom) - i64::from(bounds.top),
        }))
    }

    pub(crate) struct CharmapProcess {
        process: ProcessHandle,
        pid: u32,
        created: u64,
        window: HWND,
        thread: u32,
        checkbox: HWND,
        advanced: HWND,
        initial_check: Option<u32>,
        application_path: String,
        file_version: String,
        startup_observations: Vec<Value>,
        exited: bool,
        cleanup_result: Option<Result<Value, String>>,
    }

    impl CharmapProcess {
        pub(crate) fn spawn() -> Result<Self, String> {
            let before = session_snapshot();
            let (image, application_path) = system_application()?;
            let file_version = file_version(&image)?;
            let startup = STARTUPINFOW {
                cb: size_of::<STARTUPINFOW>() as u32,
                dwFlags: STARTF_USESHOWWINDOW,
                wShowWindow: SW_HIDE.0 as u16,
                ..Default::default()
            };
            let mut info = PROCESS_INFORMATION::default();
            unsafe {
                CreateProcessW(
                    PCWSTR(image.as_ptr()),
                    None,
                    None,
                    None,
                    false,
                    PROCESS_CREATION_FLAGS(0),
                    None,
                    PCWSTR::null(),
                    &startup,
                    &mut info,
                )
            }
            .map_err(|error| format!("CreateProcessW(charmap): {error}"))?;
            let process = ProcessHandle(info.hProcess);
            let thread_handle = ProcessHandle(info.hThread);
            drop(thread_handle);
            let mut owned = Self {
                process,
                pid: info.dwProcessId,
                created: 0,
                window: HWND::default(),
                thread: 0,
                checkbox: HWND::default(),
                advanced: HWND::default(),
                initial_check: None,
                application_path,
                file_version,
                startup_observations: Vec::new(),
                exited: false,
                cleanup_result: None,
            };
            let initialized = (|| {
                owned.created = creation_time(owned.process.0)?;
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    owned.validate_process()?;
                    let mut search = WindowSearch {
                        pid: owned.pid,
                        matches: Vec::new(),
                        failed: false,
                    };
                    unsafe { EnumWindows(Some(collect_owned), LPARAM((&raw mut search) as isize)) }
                        .map_err(|error| format!("EnumWindows: {error}"))?;
                    if search.failed || search.matches.len() > 1 {
                        return Err(
                            "owned Character Map dialog discovery was ambiguous or failed"
                                .to_owned(),
                        );
                    }
                    if let Some(&window) = search.matches.first()
                        && let (Ok(checkbox), Ok(advanced)) = unsafe {
                            (
                                GetDlgItem(Some(window), CHECKBOX_ID),
                                GetDlgItem(Some(window), ADVANCED_CONTROL_ID),
                            )
                        }
                    {
                        owned.window = window;
                        owned.thread = unsafe { GetWindowThreadProcessId(window, None) };
                        owned.checkbox = checkbox;
                        owned.advanced = advanced;
                        owned.validate_identity()?;
                        // Controls can exist before the application starts servicing messages.
                        // Retry only this read, under the original startup deadline; never replay input.
                        let check = owned.read_check();
                        owned.startup_observations.push(json!({
                            "checkboxCheckState":check.as_ref().ok(),"readError":check.as_ref().err(),
                            "session":session_snapshot(),
                        }));
                        match check {
                            Ok(value) => owned.initial_check = Some(value),
                            Err(error) if Instant::now() >= deadline => {
                                return Err(format!(
                                    "initial Character Map state unavailable before startup deadline: {error}; observations={}",
                                    json!(owned.startup_observations)
                                ));
                            }
                            Err(_) => {
                                sleep(Duration::from_millis(25));
                                continue;
                            }
                        }
                        if unsafe { IsWindowVisible(window) }.as_bool() {
                            return Err(
                                "hidden Character Map startup unexpectedly exposed its window"
                                    .to_owned(),
                            );
                        }
                        let after = session_snapshot();
                        if !crate::charmap_suite::startup_session_preserved(
                            &before,
                            &owned.startup_observations,
                            &after,
                        ) {
                            return Err(format!(
                                "hidden startup session changed or incomplete: {}",
                                json!({"before": before, "after": after})
                            ));
                        }
                        return Ok(());
                    }
                    if Instant::now() >= deadline {
                        return Err("timed out discovering new Character Map controls".to_owned());
                    }
                    sleep(Duration::from_millis(25));
                }
            })();
            if let Err(error) = initialized {
                // Cleanup can restore the foreground and destroy the discovered window.
                // Retain the failed startup's identity and read result before it runs.
                let state_before_cleanup = owned.read_state();
                let startup_failure = json!({
                    "pid": owned.pid, "processCreationTime100ns": owned.created,
                    "discoveredWindowHandleHash": (!owned.window.0.is_null())
                        .then(|| wcm_core::providers::hash_handle(owned.window_handle())),
                    "discoveredWindowThreadId": (owned.thread != 0).then_some(owned.thread),
                    "applicationPath": owned.application_path, "fileVersion": owned.file_version,
                    "startupObservations": owned.startup_observations,
                    "nativeStateBeforeCleanup": state_before_cleanup,
                    "sessionBeforeCleanup": session_snapshot(),
                    "observationScope": "owned_charmap_startup_before_cleanup",
                });
                let cleanup = owned.finish();
                return Err(format!(
                    "{error}; owned spawn cleanup: {}",
                    json!({"startupFailureObservation": startup_failure,
                        "result": cleanup, "sessionBefore": before, "sessionAfter": session_snapshot()})
                ));
            }
            Ok(owned)
        }

        pub(crate) fn window_handle(&self) -> isize {
            self.window.0 as isize
        }
        fn validate_process(&self) -> Result<(), String> {
            if unsafe { WaitForSingleObject(self.process.0, 0) } != WAIT_TIMEOUT {
                return Err("owned Character Map process is no longer running".to_owned());
            }
            if unsafe { GetProcessId(self.process.0) } != self.pid
                || creation_time(self.process.0)? != self.created
            {
                return Err("retained Character Map process identity changed".to_owned());
            }
            Ok(())
        }

        fn validate_window(&self, hwnd: HWND, expected_class: &str) -> Result<(), String> {
            let mut pid = 0;
            let thread = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            if pid != self.pid || thread == 0 || thread != self.thread {
                return Err("owned Character Map window PID/thread identity changed".to_owned());
            }
            if class_name(hwnd)? != expected_class {
                return Err(format!(
                    "owned Character Map control class changed (expected {expected_class})"
                ));
            }
            Ok(())
        }

        fn validate_identity(&self) -> Result<(), String> {
            self.validate_process()?;
            self.validate_window(self.window, "#32770")?;
            self.validate_window(self.checkbox, "Button")?;
            self.validate_window(self.advanced, "ComboBox")?;
            for (hwnd, id) in [
                (self.checkbox, CHECKBOX_ID),
                (self.advanced, ADVANCED_CONTROL_ID),
            ] {
                let current = unsafe { GetDlgItem(Some(self.window), id) }
                    .map_err(|error| format!("GetDlgItem({id}): {error}"))?;
                if current != hwnd
                    || unsafe { GetAncestor(hwnd, GA_ROOT) } != self.window
                    || unsafe { GetDlgCtrlID(hwnd) } != id
                {
                    return Err(format!(
                        "owned Character Map control identity changed ({id})"
                    ));
                }
            }
            let style = unsafe { GetWindowLongW(self.checkbox, GWL_STYLE) };
            if style & BS_TYPEMASK != BS_CHECKBOX {
                return Err("owned Advanced view control is no longer BS_CHECKBOX".to_owned());
            }
            Ok(())
        }

        fn read_check(&self) -> Result<u32, String> {
            self.validate_identity()?;
            let mut check = 0usize;
            let acknowledged = unsafe {
                SendMessageTimeoutW(
                    self.checkbox,
                    BM_GETCHECK,
                    WPARAM(0),
                    LPARAM(0),
                    SMTO_ABORTIFHUNG | SMTO_BLOCK,
                    MESSAGE_TIMEOUT_MS,
                    Some(&mut check),
                )
            }
            .0 != 0;
            self.validate_identity()?;
            if !acknowledged {
                return Err("BM_GETCHECK timed out or failed".to_owned());
            }
            if check > 1 {
                return Err(format!("unexpected Advanced view check state {check}"));
            }
            Ok(check as u32)
        }

        pub(crate) fn read_state(&self) -> Result<Value, String> {
            self.validate_identity()?;
            let (window_bounds, checkbox_bounds) = with_physical(|| {
                Ok((
                    physical_bounds(self.window)?,
                    physical_bounds(self.checkbox)?,
                ))
            })?;
            let check = self.read_check()?;
            let state = json!({
                "pid": self.pid, "processCreationTime100ns": self.created,
                "windowThreadId": self.thread,
                "windowHandleHash": wcm_core::providers::hash_handle(self.window_handle()),
                "checkboxHash": wcm_core::providers::hash_handle(self.checkbox.0 as isize),
                "checkboxControlId": CHECKBOX_ID, "checkboxClass": "Button",
                "checkboxStyle": unsafe { GetWindowLongW(self.checkbox, GWL_STYLE) } as u32,
                "checkboxBounds": checkbox_bounds, "windowBounds": window_bounds,
                "coordinateSpace": "physical_screen", "threadDpiRestored": true,
                "checkboxCheckState": check, "initialCheckboxCheckState": self.initial_check,
                "advancedControlsVisible": unsafe { IsWindowVisible(self.advanced) }.as_bool(),
                "windowMinimized": unsafe { IsIconic(self.window) }.as_bool(),
                "windowVisible": unsafe { IsWindowVisible(self.window) }.as_bool(),
                "identityMatched": true, "applicationPath": self.application_path,
                "fileVersion": self.file_version, "fileVersionVerified": true,
                "fileVersionSource": "system_application_VS_FIXEDFILEINFO",
                "startupObservations": self.startup_observations,
                "dispatched": false, "visualChangeObserved": null, "verified": false,
            });
            self.validate_identity()?;
            Ok(state)
        }
        fn change_window_state(&self, minimize: bool) -> Result<Value, String> {
            let before = self.read_state()?;
            let session_before = session_snapshot();
            self.validate_identity()?;
            // ShowWindow returns the previous visibility, not a dispatch acknowledgment.
            let previously_visible = unsafe {
                ShowWindow(
                    self.window,
                    if minimize {
                        SW_SHOWMINNOACTIVE
                    } else {
                        SW_SHOWNOACTIVATE
                    },
                )
            }
            .as_bool();
            let lowered = self.validate_identity().and_then(|()| {
                if minimize {
                    return Ok(());
                }
                unsafe {
                    SetWindowPos(
                        self.window,
                        Some(HWND_BOTTOM),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                    )
                }
                .map_err(|error| format!("SetWindowPos(NOACTIVATE, BOTTOM): {error}"))
            });
            let deadline = Instant::now() + Duration::from_millis(1000);
            let mut after = self.read_state();
            while let Ok(state) = &after {
                if state["windowMinimized"] == minimize && state["windowVisible"] == true {
                    break;
                }
                if Instant::now() >= deadline {
                    break;
                }
                sleep(Duration::from_millis(25));
                after = self.read_state();
            }
            let session_after = session_snapshot();
            let expected = after.as_ref().is_ok_and(|state| {
                state["windowMinimized"] == minimize && state["windowVisible"] == true
            });
            let changed = after.as_ref().ok().map(|state| {
                state["windowVisible"] != before["windowVisible"]
                    || state["windowMinimized"] != before["windowMinimized"]
            });
            let succeeded = lowered.is_ok() && expected;
            let report = json!({
                "operation": if minimize { "minimize_noactivate" } else { "show_noactivate" },
                "dispatched": true, "dispatchAcknowledged": null,
                "showWindowPreviousVisible": previously_visible,
                "setWindowPosAcknowledged": if minimize { None } else { Some(lowered.is_ok()) },
                "stateChangeObserved": changed, "visualChangeObserved": null,
                "verified": succeeded, "verificationScope": "native_window_state",
                "before": before, "after": after, "loweringResult": lowered,
                "sessionBefore": session_before, "sessionAfter": session_after,
            });
            if succeeded {
                Ok(report)
            } else {
                Err(format!(
                    "Character Map window-state operation failed: {report}"
                ))
            }
        }

        pub(crate) fn show_noactivate(&self) -> Result<Value, String> {
            self.change_window_state(false)
        }

        pub(crate) fn minimize_noactivate(&self) -> Result<Value, String> {
            self.change_window_state(true)
        }

        fn restore_initial(&self) -> Result<Value, String> {
            let Some(initial) = self.initial_check else {
                return Ok(json!({"attempted": false, "required": false, "verified": false}));
            };
            let session_before = session_snapshot();
            let before = self.read_check()?;
            let mut acknowledged = None;
            let mut observations = vec![json!({"elapsedMs": 0, "checkboxCheckState": before})];
            let mut failures = Vec::new();
            let attempted = before != initial;
            let mut after = before;
            if attempted {
                self.validate_identity()?;
                let mut message_result = 0usize;
                let ack = unsafe {
                    SendMessageTimeoutW(
                        self.checkbox,
                        BM_CLICK,
                        WPARAM(0),
                        LPARAM(0),
                        SMTO_ABORTIFHUNG | SMTO_BLOCK,
                        MESSAGE_TIMEOUT_MS,
                        Some(&mut message_result),
                    )
                }
                .0 != 0;
                acknowledged = Some(ack);
                if !ack {
                    failures.push("owned Advanced view BM_CLICK timed out or failed".to_owned());
                }
                let started = Instant::now();
                loop {
                    match self.read_check() {
                        Ok(check) => {
                            after = check;
                            observations.push(json!({"elapsedMs": started.elapsed().as_millis(), "checkboxCheckState": check}));
                            if check == initial {
                                break;
                            }
                        }
                        Err(error) => {
                            failures.push(error);
                            break;
                        }
                    }
                    if started.elapsed() >= Duration::from_secs(2) {
                        break;
                    }
                    sleep(Duration::from_millis(25));
                }
            }
            let matched = after == initial;
            if !matched {
                failures.push(
                    "initial Advanced view state was not restored within 2 seconds".to_owned(),
                );
            }
            let report = json!({
                "attempted": attempted, "required": true, "dispatched": attempted,
                "acknowledged": acknowledged, "dispatchAcknowledged": acknowledged,
                "observed": after != before, "stateChangeObserved": after != before,
                "visualChangeObserved": null, "verified": matched && failures.is_empty(),
                "expectedStateObserved": matched, "initial": initial, "before": before, "after": after,
                "observations": observations, "failures": failures,
                "sessionBefore": session_before, "sessionAfter": session_snapshot(),
            });
            if matched && failures.is_empty() {
                Ok(report)
            } else {
                Err(format!("restore Advanced view failed: {report}"))
            }
        }
        pub(crate) fn finish(&mut self) -> Result<Value, String> {
            if let Some(result) = &self.cleanup_result {
                return result.clone();
            }
            let session_before = session_snapshot();
            let mut failures = Vec::new();
            let running = unsafe { WaitForSingleObject(self.process.0, 0) } == WAIT_TIMEOUT;
            let restore = if running {
                self.restore_initial()
            } else {
                Err("owned process exited before Advanced view restoration".to_owned())
            };
            if let Err(error) = &restore {
                failures.push(error.clone());
            }
            let mut close_acknowledged = false;
            let mut forced_termination = false;
            if running {
                match self.validate_identity() {
                    Ok(()) => match unsafe {
                        PostMessageW(Some(self.window), WM_CLOSE, WPARAM(0), LPARAM(0))
                    } {
                        Ok(()) => close_acknowledged = true,
                        Err(error) => failures.push(format!("PostMessageW(WM_CLOSE): {error}")),
                    },
                    Err(error) => failures.push(format!("close skipped: {error}")),
                }
                let waited = unsafe { WaitForSingleObject(self.process.0, 2000) };
                if waited != WAIT_OBJECT_0 {
                    // A retained CreateProcess handle identifies this exact process even if its PID is reused.
                    let identity = unsafe { GetProcessId(self.process.0) } == self.pid
                        && (self.created == 0
                            || creation_time(self.process.0)
                                .is_ok_and(|time| time == self.created));
                    if identity {
                        forced_termination = true;
                        if let Err(error) = unsafe { TerminateProcess(self.process.0, 1) } {
                            failures.push(format!("TerminateProcess(owned handle): {error}"));
                        }
                    } else {
                        failures.push(
                            "retained process identity could not be verified for termination"
                                .to_owned(),
                        );
                    }
                    let final_wait = unsafe { WaitForSingleObject(self.process.0, 2000) };
                    if final_wait != WAIT_OBJECT_0 {
                        failures.push(format!(
                            "owned process exit was not confirmed: {final_wait:?}"
                        ));
                    }
                }
            }
            self.exited = unsafe { WaitForSingleObject(self.process.0, 0) } == WAIT_OBJECT_0;
            if !self.exited {
                failures.push(
                    "owned Character Map process remains unconfirmed after cleanup".to_owned(),
                );
            }
            let mut exit_code = 0;
            let exit_code_result = unsafe { GetExitCodeProcess(self.process.0, &mut exit_code) };
            if let Err(error) = &exit_code_result {
                failures.push(format!("GetExitCodeProcess: {error}"));
            }
            let succeeded = self.exited && failures.is_empty();
            let report = json!({
                "pid": self.pid, "processCreationTime100ns": self.created,
                "restoreAdvancedView": restore, "closeDispatched": close_acknowledged,
                "closeDispatchAcknowledged": close_acknowledged,
                "forcedTermination": forced_termination, "processExitObserved": self.exited,
                "exitCode": exit_code_result.is_ok().then_some(exit_code),
                "verified": succeeded, "verificationScope": "owned_process_exit_and_initial_setting",
                "failures": failures, "sessionBefore": session_before, "sessionAfter": session_snapshot(),
            });
            let result = if succeeded {
                Ok(report)
            } else {
                Err(format!("Character Map cleanup failed: {report}"))
            };
            self.cleanup_result = Some(result.clone());
            result
        }
    }

    impl Drop for CharmapProcess {
        fn drop(&mut self) {
            if self.cleanup_result.is_none() {
                let _ = self.finish();
            }
            if !self.exited && unsafe { GetProcessId(self.process.0) } == self.pid {
                // Last-resort cleanup never opens a PID or targets another application's window.
                let _ = unsafe { TerminateProcess(self.process.0, 1) };
                self.exited = unsafe { WaitForSingleObject(self.process.0, 2000) } == WAIT_OBJECT_0;
            }
        }
    }
}

#[cfg(windows)]
pub(crate) use imp::{CharmapProcess, session_snapshot};

#[cfg(not(windows))]
mod unsupported {
    use serde_json::{Value, json};

    pub(crate) struct CharmapProcess;

    impl CharmapProcess {
        pub(crate) fn spawn() -> Result<Self, String> {
            Err("Character Map acceptance requires Windows".to_owned())
        }
        pub(crate) fn window_handle(&self) -> isize {
            0
        }
        pub(crate) fn show_noactivate(&self) -> Result<Value, String> {
            Err("Character Map acceptance requires Windows".to_owned())
        }
        pub(crate) fn minimize_noactivate(&self) -> Result<Value, String> {
            Err("Character Map acceptance requires Windows".to_owned())
        }
        pub(crate) fn read_state(&self) -> Result<Value, String> {
            Err("Character Map acceptance requires Windows".to_owned())
        }
        pub(crate) fn finish(&mut self) -> Result<Value, String> {
            Err("Character Map acceptance requires Windows".to_owned())
        }
    }

    pub(crate) fn session_snapshot() -> Value {
        json!({"foregroundHandleHash": null, "foregroundRaw": null, "cursor": null,
            "lastInputTick": null, "threadDpiRestored": false,
            "errors": ["Character Map acceptance requires Windows"]})
    }
}

#[cfg(not(windows))]
pub(crate) use unsupported::{CharmapProcess, session_snapshot};
