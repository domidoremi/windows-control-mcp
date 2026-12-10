//! Real UIA server-to-client acceptance on a test-owned, non-activating window.
//! The full simple provider exposes WM_GETOBJECT; the host provider is not an event source.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use windows::Win32::Foundation::{E_NOTIMPL, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    IRawElementProviderSimple, IRawElementProviderSimple_Impl, ProviderOptions,
    ProviderOptions_ServerSideProvider, ProviderOptions_UseComThreading,
    StructureChangeType_ChildrenInvalidated, UIA_ControlTypePropertyId, UIA_CustomControlTypeId,
    UIA_IsContentElementPropertyId, UIA_IsControlElementPropertyId, UIA_IsEnabledPropertyId,
    UIA_IsOffscreenPropertyId, UIA_NamePropertyId, UIA_NativeWindowHandlePropertyId,
    UIA_PATTERN_ID, UIA_PROPERTY_ID, UiaDisconnectProvider, UiaHostProviderFromHwnd,
    UiaRaiseAutomationPropertyChangedEvent, UiaRaiseStructureChangedEvent,
    UiaReturnRawElementProvider, UiaRootObjectId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA,
    GetWindowLongPtrW, HWND_BOTTOM, MSG, PM_REMOVE, PeekMessageW, RegisterClassW,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, TranslateMessage, UnregisterClassW, WM_GETOBJECT, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_OVERLAPPEDWINDOW,
};
use windows::core::{Error, IUnknown, PCWSTR, implement};

use super::{NativeSubscription, subscribe};
use crate::providers::uia::{ComGuard, create_automation};
use crate::providers::window::{SessionSnapshot, hash_handle_from_hwnd};
use crate::runtime::Runtime;
use crate::types::{JsonObject, RuntimeEnv};

struct ProviderState {
    hwnd: AtomicIsize,
    name: Mutex<String>,
}

#[implement(IRawElementProviderSimple)]
struct FixtureProvider {
    state: Arc<ProviderState>,
}

impl IRawElementProviderSimple_Impl for FixtureProvider_Impl {
    fn ProviderOptions(&self) -> windows::core::Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
    }

    fn GetPatternProvider(&self, _pattern: UIA_PATTERN_ID) -> windows::core::Result<IUnknown> {
        // This event fixture does not provide semantic patterns.
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn GetPropertyValue(&self, property: UIA_PROPERTY_ID) -> windows::core::Result<VARIANT> {
        if property == UIA_NamePropertyId {
            let name = self
                .state
                .name
                .lock()
                .map_err(|_| Error::from_hresult(E_NOTIMPL))?;
            Ok(VARIANT::from(name.as_str()))
        } else if property == UIA_ControlTypePropertyId {
            Ok(VARIANT::from(UIA_CustomControlTypeId.0))
        } else if property == UIA_NativeWindowHandlePropertyId {
            Ok(VARIANT::from(self.state.hwnd.load(Ordering::Acquire) as i32))
        } else if property == UIA_IsControlElementPropertyId
            || property == UIA_IsContentElementPropertyId
            || property == UIA_IsEnabledPropertyId
        {
            Ok(VARIANT::from(true))
        } else if property == UIA_IsOffscreenPropertyId {
            Ok(VARIANT::from(false))
        } else {
            Ok(VARIANT::default())
        }
    }

    fn HostRawElementProvider(&self) -> windows::core::Result<IRawElementProviderSimple> {
        let hwnd = HWND(self.state.hwnd.load(Ordering::Acquire) as *mut std::ffi::c_void);
        unsafe { UiaHostProviderFromHwnd(hwnd) }
    }
}

struct WindowContext {
    provider: IRawElementProviderSimple,
}

unsafe extern "system" fn fixture_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_GETOBJECT && lparam.0 as i32 == UiaRootObjectId {
        let context = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const WindowContext;
        if !context.is_null() {
            let context = unsafe { &*context };
            return unsafe { UiaReturnRawElementProvider(hwnd, wparam, lparam, &context.provider) };
        }
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

struct WindowResources {
    hwnd: HWND,
    context: Box<WindowContext>,
    class: Vec<u16>,
    instance: HINSTANCE,
}

impl WindowResources {
    fn close(&mut self) -> Result<(), String> {
        let disconnect = unsafe { UiaDisconnectProvider(&self.context.provider) };
        let destroy = unsafe { DestroyWindow(self.hwnd) };
        let unregister =
            unsafe { UnregisterClassW(PCWSTR(self.class.as_ptr()), Some(self.instance)) };
        self.hwnd = HWND::default();
        disconnect.map_err(|error| format!("disconnect fixture provider: {error}"))?;
        destroy.map_err(|error| format!("destroy fixture window: {error}"))?;
        unregister.map_err(|error| format!("unregister fixture class: {error}"))
    }
}

impl Drop for WindowResources {
    fn drop(&mut self) {
        if !self.hwnd.is_invalid()
            && let Err(error) = self.close()
        {
            eprintln!("UIA fixture cleanup failed: {error}");
        }
    }
}

enum FixtureCommand {
    ChangeName(String, mpsc::Sender<Result<(), String>>),
}

fn run_fixture(
    state: Arc<ProviderState>,
    stop: Arc<AtomicBool>,
    ready: &mpsc::Sender<Result<isize, String>>,
    commands: mpsc::Receiver<FixtureCommand>,
) -> Result<(), String> {
    let _apartment = ComGuard::init_mta().map_err(|error| error.message)?;
    let instance = HINSTANCE(
        unsafe { GetModuleHandleW(None) }
            .map_err(|error| error.to_string())?
            .0,
    );
    let class: Vec<_> = format!("WcmNativeUiaEvents_{}\0", std::process::id())
        .encode_utf16()
        .collect();
    let title: Vec<_> = "WCM Native UIA Event Fixture\0".encode_utf16().collect();
    let definition = WNDCLASSW {
        lpfnWndProc: Some(fixture_proc),
        hInstance: instance,
        lpszClassName: PCWSTR(class.as_ptr()),
        ..Default::default()
    };
    if unsafe { RegisterClassW(&definition) } == 0 {
        return Err("register fixture window class failed".to_string());
    }
    let hwnd = match unsafe {
        CreateWindowExW(
            WS_EX_NOACTIVATE,
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW,
            40,
            40,
            260,
            140,
            None,
            None,
            Some(instance),
            None,
        )
    } {
        Ok(hwnd) => hwnd,
        Err(error) => {
            let _ = unsafe { UnregisterClassW(PCWSTR(class.as_ptr()), Some(instance)) };
            return Err(format!("create fixture window: {error}"));
        }
    };
    state.hwnd.store(hwnd.0 as isize, Ordering::Release);
    let provider: IRawElementProviderSimple = FixtureProvider {
        state: Arc::clone(&state),
    }
    .into();
    let mut resources = WindowResources {
        hwnd,
        context: Box::new(WindowContext { provider }),
        class,
        instance,
    };
    unsafe {
        SetWindowLongPtrW(
            hwnd,
            GWLP_USERDATA,
            (&*resources.context as *const WindowContext) as isize,
        )
    };
    let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
    unsafe {
        SetWindowPos(
            hwnd,
            Some(HWND_BOTTOM),
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
        )
    }
    .map_err(|error| format!("place fixture at Z-order bottom: {error}"))?;
    ready
        .send(Ok(hwnd.0 as isize))
        .map_err(|error| error.to_string())?;
    let mut message = MSG::default();
    while !stop.load(Ordering::Acquire) {
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            let _ = unsafe { TranslateMessage(&message) };
            unsafe { DispatchMessageW(&message) };
        }
        if let Ok(FixtureCommand::ChangeName(name, reply)) = commands.try_recv() {
            let old = {
                let mut current = state
                    .name
                    .lock()
                    .map_err(|_| "fixture name mutex poisoned")?;
                std::mem::replace(&mut *current, name.clone())
            };
            let result = (|| {
                unsafe {
                    UiaRaiseAutomationPropertyChangedEvent(
                        &resources.context.provider,
                        UIA_NamePropertyId,
                        &VARIANT::from(old.as_str()),
                        &VARIANT::from(name.as_str()),
                    )
                }
                .map_err(|error| format!("raise fixture property event: {error}"))?;
                // This is an invalidation signal, not a verified child-state change.
                unsafe {
                    UiaRaiseStructureChangedEvent(
                        &resources.context.provider,
                        StructureChangeType_ChildrenInvalidated,
                        std::ptr::null_mut(),
                        0,
                    )
                }
                .map_err(|error| format!("raise fixture structure signal: {error}"))
            })();
            let _ = reply.send(result);
        }
        thread::sleep(Duration::from_millis(5));
    }
    resources.close()?;
    state.hwnd.store(0, Ordering::Release);
    Ok(())
}

struct Fixture {
    state: Arc<ProviderState>,
    stop: Arc<AtomicBool>,
    commands: mpsc::Sender<FixtureCommand>,
    worker: Option<thread::JoinHandle<Result<(), String>>>,
    hwnd: HWND,
}

impl Fixture {
    fn start() -> Self {
        let state = Arc::new(ProviderState {
            hwnd: AtomicIsize::new(0),
            name: Mutex::new("uia-event-initial".to_string()),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let (commands, receive_commands) = mpsc::channel();
        let (ready, receive_ready) = mpsc::channel();
        let worker_state = Arc::clone(&state);
        let worker_stop = Arc::clone(&stop);
        let worker = thread::spawn(move || {
            let outcome = run_fixture(worker_state, worker_stop, &ready, receive_commands);
            if let Err(error) = &outcome {
                let _ = ready.send(Err(error.clone()));
            }
            outcome
        });
        let mut fixture = Self {
            state,
            stop,
            commands,
            worker: Some(worker),
            hwnd: HWND::default(),
        };
        let raw = receive_ready
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .unwrap();
        fixture.hwnd = HWND(raw as *mut std::ffi::c_void);
        fixture
    }

    fn change_name(&self, name: &str) {
        let (reply, receive) = mpsc::channel();
        self.commands
            .send(FixtureCommand::ChangeName(name.to_string(), reply))
            .unwrap();
        // Acknowledges the fixture mutation and event-raise APIs, not a consumer callback.
        receive
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap();
    }

    fn finish(&mut self) {
        self.stop.store(true, Ordering::Release);
        let worker = self.worker.take().unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !worker.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            worker.is_finished(),
            "UIA fixture cleanup did not finish within three seconds"
        );
        worker.join().unwrap().unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let deadline = Instant::now() + Duration::from_secs(3);
            while !worker.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(10));
            }
            if worker.is_finished() {
                match worker.join() {
                    Ok(Ok(())) => {}
                    outcome => eprintln!("UIA fixture teardown failed: {outcome:?}"),
                }
            } else {
                eprintln!("UIA fixture teardown remains pending after three seconds");
            }
        }
    }
}

fn collect_signals(subscription: &NativeSubscription) -> Vec<JsonObject> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut signals = Vec::new();
    loop {
        signals.extend(subscription.drain().unwrap().events);
        let property = signals
            .iter()
            .any(|event| event.get("property") == Some(&json!("name")));
        let structure = signals
            .iter()
            .any(|event| event.get("type") == Some(&json!("uia_structure_changed")));
        if (property && structure) || Instant::now() >= deadline {
            assert!(
                property && structure,
                "native provider-to-consumer signals missing: {signals:?}"
            );
            return signals;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn last_input_tick() -> Option<u32> {
    let mut input = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetLastInputInfo(&mut input) }
        .as_bool()
        .then_some(input.dwTime)
}

#[test]
fn native_uia_provider_signals_are_observed_but_do_not_verify_the_expected_result() {
    let before = SessionSnapshot::capture();
    let input_before = last_input_tick();
    let mut fixture = Fixture::start();
    let hash = hash_handle_from_hwnd(fixture.hwnd);
    let runtime = Runtime::new(RuntimeEnv::new());
    let start = runtime.run_tool(
        "observe.start",
        &json!({
            "includeUiaEvents": true, "includeWindowSummary": false,
            "windowHandleHash": hash, "ttlMs": 10000,
        }),
    );
    assert_eq!(start["ok"], json!(true), "{start:?}");
    assert_eq!(
        start["data"]["nativeUiaEvents"]["registrationAcknowledgements"],
        json!(2)
    );
    assert_eq!(
        start["data"]["nativeUiaEvents"]["nativeEventsComplete"],
        json!(false)
    );
    assert_eq!(start["data"]["budget"]["fullUiaScansStarted"], json!(0));
    assert_eq!(start["evidence"]["minimizedWakeAttempted"], json!(false));
    assert_eq!(start["evidence"]["windowMinimizedBefore"], json!(false));
    assert_eq!(start["evidence"]["windowMinimizedAfter"], json!(false));
    let health = runtime.run_tool("health", &json!({}));
    assert_eq!(health["data"]["heavyProvidersStarted"], json!(true));
    assert_eq!(health["data"]["heavyProvidersAutoStarted"], json!(false));
    let session_id = start["data"]["sessionId"].as_str().unwrap();
    let direct_id = format!("fixture-direct-{}", fixture.hwnd.0 as isize);
    let direct = subscribe(&direct_id, &hash, Duration::from_secs(10)).unwrap();
    // A failed duplicate request must not clean up the first registration's handlers.
    let duplicate = subscribe(&direct_id, &hash, Duration::from_secs(10)).unwrap_err();
    assert_eq!(duplicate.code, "validation_failed");
    fixture.change_name("uia-event-expected");
    let signals = collect_signals(&direct);
    assert!(
        signals
            .iter()
            .all(|event| event["verified"] == json!(false))
    );

    let deadline = Instant::now() + Duration::from_secs(2);
    let mut deltas = Vec::new();
    let mut last_snapshot;
    loop {
        last_snapshot = runtime.run_tool("observe.snapshot", &json!({"sessionId": session_id}));
        assert_eq!(last_snapshot["ok"], json!(true), "{last_snapshot:?}");
        deltas.extend(
            last_snapshot["data"]["deltaEvents"]
                .as_array()
                .unwrap()
                .clone(),
        );
        if deltas
            .iter()
            .any(|event| event["property"] == json!("name"))
            && deltas
                .iter()
                .any(|event| event["type"] == json!("uia_structure_changed"))
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "MCP did not drain native UIA signals: {deltas:?}"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        deltas
            .iter()
            .all(|event| event["seq"].is_u64() && event["verified"] == json!(false))
    );
    assert_eq!(
        last_snapshot["data"]["budgetUsage"]["screenshotsStarted"],
        json!(0)
    );
    assert_eq!(
        last_snapshot["data"]["budgetUsage"]["fullUiaScansStarted"],
        json!(0)
    );
    assert_eq!(
        last_snapshot["evidence"]["nativeEventBufferDrained"],
        json!(true)
    );
    let page = runtime.run_tool(
        "observe.events",
        &json!({"sessionId": session_id, "limit": 1}),
    );
    assert_eq!(page["data"]["events"].as_array().unwrap().len(), 1);
    assert_eq!(page["data"]["nextCursor"], json!(1));
    let remaining = runtime.run_tool(
        "observe.events",
        &json!({
            "sessionId": session_id, "cursor": 1, "limit": 100, "refresh": false,
        }),
    );
    assert!(deltas.iter().all(|event| {
        remaining["data"]["events"]
            .as_array()
            .unwrap()
            .contains(event)
    }));
    assert_eq!(remaining["data"]["verified"], json!(false));
    assert_eq!(remaining["evidence"]["refreshed"], json!(false));

    // Independent expected-state read, separate from the unverified MCP signals.
    let apartment = ComGuard::init_mta().unwrap();
    let automation = create_automation().unwrap();
    let element = unsafe { automation.ElementFromHandle(fixture.hwnd) }.unwrap();
    let actual_name = unsafe { element.CurrentName() }.unwrap().to_string();
    assert_eq!(actual_name, "uia-event-expected");
    assert_eq!(*fixture.state.name.lock().unwrap(), actual_name);
    drop(element);
    drop(automation);
    drop(apartment);
    let status = direct.close().unwrap();
    assert_eq!(status["cleanupAcknowledgements"], json!(2));
    assert_eq!(status["pendingHandlerCount"], json!(0));
    assert_eq!(status["registrationState"], json!("closed"));
    let stopped = runtime.run_tool("observe.stop", &json!({"sessionId": session_id}));
    assert_eq!(stopped["ok"], json!(true), "{stopped:?}");
    assert_eq!(
        stopped["data"]["nativeHandlerRemovalAcknowledged"],
        json!(true)
    );
    assert_eq!(
        stopped["data"]["nativeUiaEvents"]["pendingHandlerCount"],
        json!(0)
    );
    assert_eq!(stopped["data"]["verified"], json!(false));
    let expired_read = runtime.run_tool("observe.snapshot", &json!({"sessionId": session_id}));
    assert_eq!(expired_read["error"]["code"], json!("target_not_found"));

    // TTL cleanup must finish without a polling MCP request and suppress later callbacks.
    let ttl = subscribe("fixture-ttl", &hash, Duration::from_millis(100)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while ttl.status()["registrationState"] != json!("closed") && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(ttl.status()["registrationState"], json!("closed"));
    assert_eq!(ttl.status()["pendingHandlerCount"], json!(0));
    let received_before = ttl.status()["eventsReceived"].clone();
    fixture.change_name("uia-event-after-expiry");
    assert_eq!(ttl.status()["eventsReceived"], received_before);
    assert_eq!(ttl.status()["callbacksCancelled"], json!(true));
    drop(ttl);
    drop(direct);
    let before_fixture_cleanup = SessionSnapshot::capture();
    let input_before_cleanup = last_input_tick();
    let target_was_foreground = before_fixture_cleanup.foreground == Some(fixture.hwnd.0 as isize);
    fixture.finish();
    let after = SessionSnapshot::capture();
    let input_after = last_input_tick();
    eprintln!(
        "Native UIA acceptance: target={hash}; foreground/cursor {before:?} -> before fixture cleanup {before_fixture_cleanup:?} -> {after:?}; input ticks {input_before:?} -> {input_before_cleanup:?} -> {input_after:?}; targetWasForegroundBeforeCleanup={target_was_foreground}; property event received; expected name read independently; handlers removed."
    );
    assert_eq!(
        after, before,
        "native UIA fixture changed session endpoints"
    );
    assert!(
        signals
            .iter()
            .all(|event| event["eventSource"] == Value::String("uia-native".to_string()))
    );
}
