//! Explicit application-acceptance occluder. It never enumerates unrelated windows.

#[cfg(windows)]
mod imp {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, mpsc};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, HDC, InvalidateRect,
        PAINTSTRUCT, UpdateWindow,
    };
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        SetThreadDpiAwarenessContext,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GW_HWNDPREV, GW_OWNER,
        GWLP_USERDATA, GetClientRect, GetWindow, GetWindowLongPtrW, GetWindowThreadProcessId,
        HWND_BOTTOM, IsIconic, IsWindow, IsWindowVisible, MSG, PM_REMOVE, PeekMessageW,
        PostMessageW, PostQuitMessage, RegisterClassW, SW_SHOWNOACTIVATE, SWP_ASYNCWINDOWPOS,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SetWindowLongPtrW, SetWindowPos,
        ShowWindow, TranslateMessage, UnregisterClassW, WM_CLOSE, WM_DESTROY, WM_PAINT,
        WM_PRINTCLIENT, WM_QUIT, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
    };
    use windows::core::PCWSTR;

    const WAIT: Duration = Duration::from_secs(5);
    const COLOR: [u8; 4] = [220, 20, 180, 255];
    static CLASS_SEQUENCE: AtomicU64 = AtomicU64::new(0);

    #[derive(Clone, Copy)]
    struct Identity {
        raw: isize,
        process: u32,
        thread: u32,
    }

    impl Identity {
        fn read(raw: isize) -> Result<Self, String> {
            let hwnd = HWND(raw as *mut _);
            let mut process = 0;
            let thread = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut process)) };
            if raw == 0 || thread == 0 || process == 0 || !unsafe { IsWindow(Some(hwnd)) }.as_bool()
            {
                return Err("application-occluder window identity is unavailable".into());
            }
            Ok(Self {
                raw,
                process,
                thread,
            })
        }

        fn check(self) -> Result<HWND, String> {
            let now = Self::read(self.raw)?;
            if (now.process, now.thread) != (self.process, self.thread) {
                return Err("application-occluder window thread/process changed".into());
            }
            Ok(HWND(self.raw as *mut _))
        }
    }

    struct DpiScope {
        prior: DPI_AWARENESS_CONTEXT,
        restore_pending: bool,
    }

    impl DpiScope {
        fn enter() -> Result<Self, String> {
            let prior =
                unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
            if prior.0.is_null() {
                return Err("enter PMv2 for application occluder failed".into());
            }
            Ok(Self {
                prior,
                restore_pending: true,
            })
        }

        fn restore(&mut self) -> bool {
            self.restore_pending = false;
            !unsafe { SetThreadDpiAwarenessContext(self.prior) }
                .0
                .is_null()
        }
    }

    impl Drop for DpiScope {
        fn drop(&mut self) {
            if self.restore_pending
                && unsafe { SetThreadDpiAwarenessContext(self.prior) }
                    .0
                    .is_null()
            {
                eprintln!("application-occluder PMv2 context restoration failed");
            }
        }
    }

    struct WindowOwner {
        hwnd: HWND,
        destroy_attempted: bool,
        // The pointer in GWLP_USERDATA stays valid until DestroyWindow completes.
        paint_failed: Arc<AtomicBool>,
    }

    impl WindowOwner {
        fn destroy(&mut self) -> Result<(), String> {
            self.destroy_attempted = true;
            if !unsafe { IsWindow(Some(self.hwnd)) }.as_bool() {
                return Ok(());
            }
            unsafe { DestroyWindow(self.hwnd) }
                .map_err(|error| format!("destroy application occluder: {error}"))?;
            if unsafe { IsWindow(Some(self.hwnd)) }.as_bool() {
                return Err("application occluder remained after DestroyWindow".into());
            }
            Ok(())
        }
    }

    impl Drop for WindowOwner {
        fn drop(&mut self) {
            if !self.destroy_attempted
                && let Err(error) = self.destroy()
            {
                eprintln!("{error}");
            }
            if unsafe { IsWindow(Some(self.hwnd)) }.as_bool() {
                // A live window must not retain a dangling GWLP_USERDATA pointer.
                unsafe { SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0) };
            }
        }
    }

    fn paint(hwnd: HWND, hdc: HDC) {
        let mut rect = RECT::default();
        let rect_read = unsafe { GetClientRect(hwnd, &mut rect) }.is_ok();
        let brush = unsafe {
            CreateSolidBrush(COLORREF(
                u32::from(COLOR[0]) | u32::from(COLOR[1]) << 8 | u32::from(COLOR[2]) << 16,
            ))
        };
        let filled =
            rect_read && !brush.is_invalid() && unsafe { FillRect(hdc, &rect, brush) } != 0;
        let deleted = !brush.is_invalid() && unsafe { DeleteObject(brush.into()) }.as_bool();
        if !filled || !deleted {
            mark_paint_failed(hwnd);
        }
    }

    fn mark_paint_failed(hwnd: HWND) {
        let pointer = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const AtomicBool;
        if !pointer.is_null() {
            unsafe { &*pointer }.store(true, Ordering::Release);
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match message {
            WM_PAINT => {
                let mut state = PAINTSTRUCT::default();
                let hdc = unsafe { BeginPaint(hwnd, &mut state) };
                paint(hwnd, hdc);
                if !unsafe { EndPaint(hwnd, &state) }.as_bool() {
                    mark_paint_failed(hwnd);
                }
                LRESULT(0)
            }
            WM_PRINTCLIENT => {
                paint(hwnd, HDC(wparam.0 as *mut _));
                LRESULT(0)
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
        }
    }

    pub(crate) struct OwnedOccluder {
        target: Identity,
        occluder: Option<Identity>,
        worker: Option<JoinHandle<Result<Value, String>>>,
        cancel: Arc<AtomicBool>,
        paint_failed: Arc<AtomicBool>,
        cleanup: Option<Result<Value, String>>,
    }

    impl OwnedOccluder {
        pub(crate) fn create(target_raw: isize) -> Result<Self, String> {
            let target = Identity::read(target_raw)?;
            let cancel = Arc::new(AtomicBool::new(false));
            let paint_failed = Arc::new(AtomicBool::new(false));
            let (ready_send, ready_receive) = mpsc::sync_channel(1);
            let worker_cancel = Arc::clone(&cancel);
            let worker_paint = Arc::clone(&paint_failed);
            let worker = thread::Builder::new()
                .name("wcm-charmap-occluder".into())
                .stack_size(256 * 1024)
                .spawn(move || worker(target, worker_cancel, worker_paint, ready_send))
                .map_err(|error| format!("start application-occluder thread: {error}"))?;
            let mut owned = Self {
                target,
                occluder: None,
                worker: Some(worker),
                cancel,
                paint_failed,
                cleanup: None,
            };
            let startup = ready_receive
                .recv_timeout(WAIT)
                .map_err(|error| {
                    format!("application-occluder startup receipt unavailable: {error}")
                })
                .and_then(|result| result);
            match startup {
                Ok(identity) => {
                    owned.occluder = Some(identity);
                    Ok(owned)
                }
                Err(error) => {
                    let cleanup = owned.finish();
                    Err(format!("{error}; startupCleanup={cleanup:?}"))
                }
            }
        }

        pub(crate) fn evidence(&self) -> Result<Value, String> {
            let target = self.target.check()?;
            let identity = self
                .occluder
                .ok_or("application occluder was not created")?;
            let occluder = identity.check()?;
            let target_rect = wcm_core::providers::dpi::window_rect_in_screen(target)
                .ok_or("read physical application target rect failed")?;
            let occluder_rect = wcm_core::providers::dpi::window_rect_in_screen(occluder)
                .ok_or("read physical application occluder rect failed")?;
            let neighbor = unsafe { GetWindow(target, GW_HWNDPREV) }.ok();
            let owner = unsafe { GetWindow(occluder, GW_OWNER) }.ok();
            self.target.check()?;
            identity.check()?;
            Ok(json!({
                "targetHash": wcm_core::providers::hash_handle(self.target.raw),
                "occluderHash": wcm_core::providers::hash_handle(identity.raw),
                "targetProcessId": self.target.process,
                "targetThreadId": self.target.thread,
                "occluderProcessId": identity.process,
                "occluderThreadId": identity.thread,
                "targetBounds": target_rect.to_bounds_object(),
                "occluderBounds": occluder_rect.to_bounds_object(),
                "targetVisible": unsafe { IsWindowVisible(target) }.as_bool(),
                "occluderVisible": unsafe { IsWindowVisible(occluder) }.as_bool(),
                "targetMinimized": unsafe { IsIconic(target) }.as_bool(),
                "occluderMinimized": unsafe { IsIconic(occluder) }.as_bool(),
                "occluderImmediatelyAboveTarget": neighbor == Some(occluder),
                "occluderOwnedByTarget": owner == Some(target),
                "targetPredecessorHash": neighbor.map(|hwnd| wcm_core::providers::hash_handle(hwnd.0 as isize)),
                "occluderOwnerHash": owner.map(|hwnd| wcm_core::providers::hash_handle(hwnd.0 as isize)),
                "targetContainedByOccluder": occluder_rect.left <= target_rect.left
                    && occluder_rect.top <= target_rect.top && occluder_rect.right >= target_rect.right
                    && occluder_rect.bottom >= target_rect.bottom,
                "colorRgba": COLOR,
                "paintApiFailureObserved": self.paint_failed.load(Ordering::Acquire),
                "coordinateUnits": "physical_pixels",
                "identityScope": "thread_process",
                "observationScope": "window-rect-containment-and-neighbor",
                "systemInputDispatched": false,
            }))
        }

        pub(crate) fn finish(&mut self) -> Result<Value, String> {
            if let Some(cleanup) = &self.cleanup {
                return cleanup.clone();
            }
            let posted = self.occluder.map(|identity| {
                identity.check().and_then(|hwnd| {
                    unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) }
                        .map_err(|error| format!("post application-occluder close: {error}"))
                })
            });
            self.cancel.store(true, Ordering::Release);
            let result = self.join_finished();
            let cleanup = match result {
                Ok(worker) => Ok(json!({
                    "closePostAcknowledged": posted.as_ref().map(Result::is_ok),
                    "closePostError": posted.and_then(Result::err),
                    "cancellationRequested": true,
                    "threadExitObserved": true,
                    "threadJoined": true,
                    "worker": worker,
                })),
                Err(error) => Err(format!(
                    "{error}; closePost={posted:?}; cancellationRequested=true; threadHandleConsumed={}",
                    self.worker.is_none(),
                )),
            };
            self.cleanup = Some(cleanup.clone());
            cleanup
        }

        fn join_finished(&mut self) -> Result<Value, String> {
            let deadline = Instant::now() + WAIT;
            while self
                .worker
                .as_ref()
                .is_some_and(|worker| !worker.is_finished())
            {
                if Instant::now() >= deadline {
                    return Err(
                        "application-occluder thread exit was not observed within 5000 ms".into(),
                    );
                }
                thread::sleep(Duration::from_millis(10));
            }
            let worker = self
                .worker
                .take()
                .ok_or("application-occluder thread handle unavailable")?;
            worker
                .join()
                .map_err(|_| "application-occluder thread panicked".to_string())?
        }
    }

    impl Drop for OwnedOccluder {
        fn drop(&mut self) {
            if self.cleanup.is_none() {
                if let Err(error) = self.finish() {
                    eprintln!("{error}");
                }
            } else if self.worker.is_some() {
                // Recheck the same cancelled worker; never start another helper or close a reused HWND.
                if let Err(error) = self.join_finished() {
                    eprintln!("application-occluder cleanup recheck: {error}");
                }
            }
        }
    }

    fn worker(
        target: Identity,
        cancel: Arc<AtomicBool>,
        paint_failed: Arc<AtomicBool>,
        ready: mpsc::SyncSender<Result<Identity, String>>,
    ) -> Result<Value, String> {
        let mut ready_sent = false;
        let result = (|| {
            let mut dpi = DpiScope::enter()?;
            let outcome = (|| {
                let class_name: Vec<u16> = format!(
                    "WcmCharmapOccluder-{}-{}",
                    std::process::id(),
                    CLASS_SEQUENCE.fetch_add(1, Ordering::Relaxed)
                )
                .encode_utf16()
                .chain(Some(0))
                .collect();
                let class = WNDCLASSW {
                    lpfnWndProc: Some(wnd_proc),
                    lpszClassName: PCWSTR(class_name.as_ptr()),
                    ..Default::default()
                };
                if unsafe { RegisterClassW(&class) } == 0 {
                    return Err("register application-occluder window class failed".into());
                }
                let outcome = run_window(target, &cancel, paint_failed, &class_name, |identity| {
                    ready
                        .send(Ok(identity))
                        .map_err(|_| "application-occluder startup receiver closed".to_string())?;
                    ready_sent = true;
                    Ok(())
                });
                let unregister = unsafe { UnregisterClassW(PCWSTR(class_name.as_ptr()), None) }
                    .map_err(|error| {
                        format!("unregister application-occluder window class: {error}")
                    });
                match (outcome, unregister) {
                    (Ok(mut data), Ok(())) => {
                        data["windowClassUnregistered"] = json!(true);
                        Ok(data)
                    }
                    (Err(error), other) => Err(format!("{error}; windowClassCleanup={other:?}")),
                    (Ok(data), Err(error)) => Err(format!("{error}; windowCleanup={data}")),
                }
            })();
            let restored = dpi.restore();
            match (outcome, restored) {
                (Ok(mut data), true) => {
                    data["dpiContextRestored"] = json!(true);
                    Ok(data)
                }
                (result, false) => Err(format!(
                    "application-occluder PMv2 context restoration failed; windowOutcome={result:?}"
                )),
                (Err(error), true) => Err(error),
            }
        })();
        if !ready_sent && let Err(error) = &result {
            let _ = ready.send(Err(error.clone()));
        }
        result
    }

    fn run_window(
        target: Identity,
        cancel: &AtomicBool,
        paint_failed: Arc<AtomicBool>,
        class_name: &[u16],
        mut ready: impl FnMut(Identity) -> Result<(), String>,
    ) -> Result<Value, String> {
        if cancel.load(Ordering::Acquire) {
            return Err("application-occluder startup was cancelled".into());
        }
        let target_hwnd = target.check()?;
        let rect = wcm_core::providers::dpi::window_rect_in_screen(target_hwnd)
            .filter(|rect| !rect.is_empty())
            .ok_or("application target physical rect is unavailable")?;
        let width = i32::try_from(rect.width()).map_err(|_| "application target width overflow")?;
        let height =
            i32::try_from(rect.height()).map_err(|_| "application target height overflow")?;
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                PCWSTR(class_name.as_ptr()),
                PCWSTR::null(),
                WS_POPUP,
                rect.left,
                rect.top,
                width,
                height,
                Some(target_hwnd),
                None,
                None,
                None,
            )
        }
        .map_err(|error| format!("create application occluder: {error}"))?;
        let mut window = WindowOwner {
            hwnd,
            destroy_attempted: false,
            paint_failed,
        };
        let pointer = Arc::as_ptr(&window.paint_failed);
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, pointer as isize) };
        let identity = Identity::read(hwnd.0 as isize)?;
        target.check()?;
        let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
        unsafe {
            SetWindowPos(
                target_hwnd,
                Some(HWND_BOTTOM),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_ASYNCWINDOWPOS,
            )
        }
        .map_err(|error| format!("lower application target and owned occluder: {error}"))?;
        let placement_deadline = Instant::now() + Duration::from_millis(500);
        loop {
            target.check()?;
            if unsafe { GetWindow(target_hwnd, GW_HWNDPREV) }.ok() == Some(hwnd) {
                break;
            }
            if Instant::now() >= placement_deadline || cancel.load(Ordering::Acquire) {
                return Err(
                    "application occluder was not observed immediately above target".into(),
                );
            }
            if let Ok(previous) = unsafe { GetWindow(target_hwnd, GW_HWNDPREV) } {
                unsafe {
                    SetWindowPos(
                        hwnd,
                        Some(previous),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER,
                    )
                }
                .map_err(|error| {
                    format!("place application occluder immediately above target: {error}")
                })?;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let invalidated = unsafe { InvalidateRect(Some(hwnd), None, true) }.as_bool();
        let updated = unsafe { UpdateWindow(hwnd) }.as_bool();
        if !invalidated || !updated || window.paint_failed.load(Ordering::Acquire) {
            return Err(format!(
                "initial application-occluder paint failed; invalidated={invalidated}; updated={updated}"
            ));
        }
        ready(identity)?;
        let mut message = MSG::default();
        while !cancel.load(Ordering::Acquire) {
            while !cancel.load(Ordering::Acquire)
                && unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool()
            {
                if message.message == WM_QUIT {
                    window.destroy()?;
                    return Ok(
                        json!({"windowDestroyedObserved":true,"paintApiFailureObserved":window.paint_failed.load(Ordering::Acquire)}),
                    );
                }
                let _ = unsafe { TranslateMessage(&message) };
                let _ = unsafe { DispatchMessageW(&message) };
            }
            thread::sleep(Duration::from_millis(10));
        }
        window.destroy()?;
        Ok(
            json!({"windowDestroyedObserved":true,"paintApiFailureObserved":window.paint_failed.load(Ordering::Acquire)}),
        )
    }
}

#[cfg(windows)]
pub(crate) use imp::OwnedOccluder;
