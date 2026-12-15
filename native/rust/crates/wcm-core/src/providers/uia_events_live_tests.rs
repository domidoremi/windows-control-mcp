//! Real UIA server-to-client acceptance on a test-owned, non-activating window.
//! The full simple provider exposes WM_GETOBJECT; the host provider is not an event source.

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use windows::Win32::Foundation::{E_NOTIMPL, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    IRawElementProviderSimple, IRawElementProviderSimple_Impl, IValueProvider, IValueProvider_Impl,
    ProviderOptions, ProviderOptions_ServerSideProvider, ProviderOptions_UseComThreading,
    StructureChangeType_ChildrenInvalidated, UIA_ControlTypePropertyId, UIA_CustomControlTypeId,
    UIA_IsContentElementPropertyId, UIA_IsControlElementPropertyId, UIA_IsEnabledPropertyId,
    UIA_IsOffscreenPropertyId, UIA_IsPasswordPropertyId, UIA_NamePropertyId,
    UIA_NativeWindowHandlePropertyId, UIA_PATTERN_ID, UIA_PROPERTY_ID, UIA_ValuePatternId,
    UiaDisconnectProvider, UiaHostProviderFromHwnd, UiaRaiseAutomationPropertyChangedEvent,
    UiaRaiseStructureChangedEvent, UiaReturnRawElementProvider, UiaRootObjectId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA,
    GetWindowLongPtrW, HWND_BOTTOM, MSG, PM_REMOVE, PeekMessageW, RegisterClassW,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, TranslateMessage, UnregisterClassW, WM_GETOBJECT, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_OVERLAPPEDWINDOW,
};
use windows::core::{BOOL, BSTR, Error, IUnknown, IUnknownImpl, Interface, PCWSTR, implement};

use super::{NativeSubscription, subscribe};
use crate::providers::uia::{ComGuard, create_automation};
use crate::providers::window::{SessionSnapshot, hash_handle_from_hwnd};
use crate::runtime::Runtime;
use crate::types::{JsonObject, RuntimeEnv};

struct ProviderState {
    hwnd: AtomicIsize,
    name: Mutex<String>,
    name_reads: AtomicUsize,
    value: Mutex<String>,
    value_writes: AtomicUsize,
    ignore_write: AtomicBool,
}

#[implement(IRawElementProviderSimple, IValueProvider)]
struct FixtureProvider {
    state: Arc<ProviderState>,
}

impl IRawElementProviderSimple_Impl for FixtureProvider_Impl {
    fn ProviderOptions(&self) -> windows::core::Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
    }

    fn GetPatternProvider(&self, pattern: UIA_PATTERN_ID) -> windows::core::Result<IUnknown> {
        if pattern == UIA_ValuePatternId {
            return self.to_interface::<IValueProvider>().cast();
        }
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn GetPropertyValue(&self, property: UIA_PROPERTY_ID) -> windows::core::Result<VARIANT> {
        if property == UIA_NamePropertyId {
            let name = self
                .state
                .name
                .lock()
                .map_err(|_| Error::from_hresult(E_NOTIMPL))?;
            let value = VARIANT::from(name.as_str());
            // Publish only after copying the old value, so test mutations follow a negative read.
            self.state.name_reads.fetch_add(1, Ordering::Release);
            Ok(value)
        } else if property == UIA_ControlTypePropertyId {
            Ok(VARIANT::from(UIA_CustomControlTypeId.0))
        } else if property == UIA_NativeWindowHandlePropertyId {
            Ok(VARIANT::from(self.state.hwnd.load(Ordering::Acquire) as i32))
        } else if property == UIA_IsControlElementPropertyId
            || property == UIA_IsContentElementPropertyId
            || property == UIA_IsEnabledPropertyId
        {
            Ok(VARIANT::from(true))
        } else if property == UIA_IsOffscreenPropertyId || property == UIA_IsPasswordPropertyId {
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

impl IValueProvider_Impl for FixtureProvider_Impl {
    fn SetValue(&self, val: &PCWSTR) -> windows::core::Result<()> {
        let text = unsafe { val.to_string() }.map_err(|_| Error::from_hresult(E_NOTIMPL))?;
        if !self.state.ignore_write.load(Ordering::Acquire) {
            *self
                .state
                .value
                .lock()
                .map_err(|_| Error::from_hresult(E_NOTIMPL))? = text;
        }
        self.state.value_writes.fetch_add(1, Ordering::Release);
        Ok(())
    }

    fn Value(&self) -> windows::core::Result<BSTR> {
        let value = self
            .state
            .value
            .lock()
            .map_err(|_| Error::from_hresult(E_NOTIMPL))?;
        Ok(BSTR::from(value.as_str()))
    }

    fn IsReadOnly(&self) -> windows::core::Result<BOOL> {
        Ok(false.into())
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
    ChangeName(String, bool, mpsc::Sender<Result<(), String>>),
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
        while !stop.load(Ordering::Acquire)
            && unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool()
        {
            let _ = unsafe { TranslateMessage(&message) };
            unsafe { DispatchMessageW(&message) };
        }
        if let Ok(FixtureCommand::ChangeName(name, raise_events, reply)) = commands.try_recv() {
            let old = {
                let mut current = state
                    .name
                    .lock()
                    .map_err(|_| "fixture name mutex poisoned")?;
                std::mem::replace(&mut *current, name.clone())
            };
            let result = (|| {
                if !raise_events {
                    return Ok(());
                }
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
            name_reads: AtomicUsize::new(0),
            value: Mutex::new("initial".to_string()),
            value_writes: AtomicUsize::new(0),
            ignore_write: AtomicBool::new(false),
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
            .send(FixtureCommand::ChangeName(name.to_string(), true, reply))
            .unwrap();
        // Acknowledges the fixture mutation and event-raise APIs, not a consumer callback.
        receive
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap();
    }

    fn after_next_name_read<T: Send + 'static>(
        &self,
        action: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> thread::JoinHandle<Result<T, String>> {
        let state = Arc::clone(&self.state);
        let reads = state.name_reads.load(Ordering::Acquire);
        thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(2);
            while state.name_reads.load(Ordering::Acquire) == reads && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            if state.name_reads.load(Ordering::Acquire) == reads {
                return Err("UIA waiter did not perform the expected initial Name read".to_string());
            }
            action()
        })
    }

    fn change_after_next_read(
        &self,
        name: &str,
        raise_events: bool,
    ) -> thread::JoinHandle<Result<(), String>> {
        let commands = self.commands.clone();
        let name = name.to_string();
        self.after_next_name_read(move || {
            let (reply, receive) = mpsc::channel();
            commands
                .send(FixtureCommand::ChangeName(name, raise_events, reply))
                .map_err(|error| error.to_string())?;
            receive
                .recv_timeout(Duration::from_secs(2))
                .map_err(|error| error.to_string())?
        })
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

fn quiet_session_before_fixture() -> (SessionSnapshot, u32) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let first = SessionSnapshot::capture();
        let tick = last_input_tick().expect("missing input sample before UIA fixture");
        thread::sleep(Duration::from_millis(500));
        if first.foreground.is_some()
            && first.cursor.is_some()
            && last_input_tick() == Some(tick)
            && SessionSnapshot::capture() == first
        {
            return (first, tick);
        }
    }
    panic!("no stable foreground, cursor and input samples before starting UIA fixture");
}

#[test]
fn native_value_pattern_distinguishes_acknowledgement_change_and_exact_readback() {
    let (before, input_before) = quiet_session_before_fixture();
    let mut fixture = Fixture::start();
    let hash = hash_handle_from_hwnd(fixture.hwnd);
    let check_session = |stage: &str, fixture: &Fixture| {
        let checkpoint = SessionSnapshot::capture();
        let session = checkpoint.observation_since(before);
        let input_changed = last_input_tick().map(|tick| tick != input_before);
        let writes = fixture.state.value_writes.load(Ordering::Acquire);
        let target_foreground = checkpoint.foreground == Some(fixture.hwnd.0 as isize);
        eprintln!(
            "UIA value fixture {stage}: writes={writes} {session:?} inputTickChanged={input_changed:?} targetForeground={target_foreground}"
        );
        assert_eq!(session.foreground_preserved, Some(true), "{stage}");
        assert_eq!(session.cursor_preserved, Some(true), "{stage}");
        assert!(!target_foreground, "{stage}");
    };
    check_session("created", &fixture);
    let runtime = Runtime::new(RuntimeEnv::new());
    let resolved = runtime.run_tool(
        "target.resolve",
        &json!({
            "kind":"uia", "windowHandleHash":hash.to_ascii_uppercase(), "timeoutMs":3000,
            "query":{"windowHandleHash":hash, "name":"uia-event-initial"}
        }),
    );
    assert_eq!(resolved["ok"], true, "{resolved:?}");
    let target_id = resolved["data"]["targetId"].as_str().unwrap();
    assert_eq!(resolved["data"]["target"]["windowHandleHash"], hash);
    check_session("resolved", &fixture);
    let conflict = runtime.run_tool(
        "action.interact",
        &json!({
            "targetId":target_id, "windowHandleHash":"synthetic-different-window",
            "action":"typeText", "text":"not sent", "executionMode":"semantic"
        }),
    );
    assert_eq!(conflict["error"]["code"], "validation_failed");
    assert_eq!(conflict["evidence"]["dispatched"], false);
    assert_eq!(fixture.state.value_writes.load(Ordering::Acquire), 0);
    check_session("conflict rejected", &fixture);
    let expected = "原生 UIA 🪟";
    for (writes, text, ignore, changed, matched) in [
        (1, expected, false, true, true),
        (2, expected, false, false, true),
        (3, "ignored fixture value", true, false, false),
    ] {
        check_session("before write", &fixture);
        fixture.state.ignore_write.store(ignore, Ordering::Release);
        let result = runtime.run_tool(
            "action.interact",
            &json!({
                "targetId":format!(" {target_id} "), "windowHandleHash":hash.to_ascii_uppercase(),
                "action":"typeText", "text":text, "executionMode":"semantic", "timeoutMs":3000
            }),
        );
        check_session("after write", &fixture);
        assert_eq!(result["ok"], true, "{result:?}");
        assert_eq!(fixture.state.value_writes.load(Ordering::Acquire), writes);
        assert_eq!(*fixture.state.value.lock().unwrap(), expected);
        for payload in [&result["data"], &result["evidence"]] {
            assert_eq!(payload["route"], "uia-semantic");
            assert_eq!(payload["dispatched"], true);
            assert_eq!(payload["dispatchPrimitiveAcknowledgements"], 1);
            assert_eq!(payload["verificationMethod"], "uia_value_readback");
            assert_eq!(payload["valueChangeObserved"], changed, "{payload}");
            assert_eq!(payload["expectedValueObserved"], matched);
            assert_eq!(payload["valueVerified"], matched);
            assert_eq!(payload["verified"], false);
            assert_eq!(payload.get("visualChangeObserved"), Some(&Value::Null));
            for key in ["foregroundPreserved", "cursorPreserved", "backgroundSafe"] {
                assert_eq!(payload[key], true, "{key}: {payload}");
            }
            for key in [
                "fallbackAttempted",
                "minimizedWakeAttempted",
                "windowMinimizedBefore",
                "windowMinimizedAfter",
            ] {
                assert_eq!(payload[key], false, "{key}: {payload}");
            }
        }
    }
    fixture.finish();
    assert_eq!(fixture.state.hwnd.load(Ordering::Acquire), 0);
    check_session("closed", &fixture);
}

#[test]
fn native_wait_rechecks_expected_state_preserves_events_and_cancels_with_its_session() {
    let before = SessionSnapshot::capture();
    let input_before = last_input_tick();
    let mut fixture = Fixture::start();
    let hash = hash_handle_from_hwnd(fixture.hwnd);
    let runtime = Arc::new(Runtime::new(RuntimeEnv::new()));
    let start = runtime.run_tool(
        "observe.start",
        &json!({
            "includeUiaEvents": true, "includeWindowSummary": false,
            "windowHandleHash": hash, "ttlMs": 10000,
        }),
    );
    assert_eq!(start["ok"], json!(true), "{start:?}");
    let session_id = start["data"]["sessionId"].as_str().unwrap().to_string();

    let window_present = runtime.run_tool(
        "observe.waitFor",
        &json!({
            "condition": "window_present", "windowHandleHash": format!(" {} ", hash.to_ascii_uppercase()),
            "timeoutMs": 3000, "intervalMs": 50,
        }),
    );
    assert_eq!(window_present["ok"], json!(true), "{window_present:?}");
    assert_eq!(window_present["data"]["route"], json!("win32-window-query"));
    assert_eq!(window_present["data"]["conditionVerified"], json!(true));
    assert_eq!(window_present["data"]["verified"], json!(false));
    assert_eq!(
        window_present["data"]["window"]["windowHandleHash"],
        json!(hash)
    );
    assert_eq!(window_present["data"]["lastObservation"]["count"], json!(1));
    let window_mismatch = runtime.run_tool(
        "observe.waitFor",
        &json!({
            "condition": "window_absent",
            "query": {"windowHandleHash": hash, "className": "WcmNativeUiaEvents_NotTheFixture"},
            "timeoutMs": 3000, "intervalMs": 50,
        }),
    );
    assert_eq!(window_mismatch["ok"], json!(true), "{window_mismatch:?}");
    assert_eq!(window_mismatch["data"]["conditionVerified"], json!(true));
    assert_eq!(window_mismatch["data"]["verified"], json!(false));
    assert_eq!(
        window_mismatch["data"]["lastObservation"]["count"],
        json!(1)
    );
    assert_eq!(
        window_mismatch["data"]["lastObservation"]["observationStatus"],
        json!("not_found")
    );

    let mutation = fixture.change_after_next_read("wait-event-expected", true);
    let matched = runtime.run_tool(
        "observe.waitFor",
        &json!({
            "sessionId": session_id, "condition": "uia_present",
            "query": {"name": "wait-event-expected"}, "timeoutMs": 3000,
            "intervalMs": 50, "eventFallbackMs": 1000,
        }),
    );
    mutation.join().unwrap().unwrap();
    assert_eq!(matched["ok"], json!(true), "{matched:?}");
    assert!(
        matched["data"]["attempts"].as_u64().unwrap() >= 2,
        "{matched:?}"
    );
    assert!(
        matched["data"]["nativeEventWakeups"].as_u64().unwrap() >= 1,
        "{matched:?}"
    );
    assert_eq!(matched["data"]["conditionVerified"], json!(true));
    assert_eq!(matched["data"]["verified"], json!(false));
    assert_eq!(
        matched["data"]["lastObservation"]["observationStatus"],
        json!("found")
    );
    assert_eq!(
        matched["data"]["waitRoute"],
        json!("uia-native-events-with-periodic-recheck")
    );
    assert_eq!(matched["data"]["nativeEventsConsumed"], json!(false));
    assert_eq!(matched["data"]["minimizedWakeAttempted"], json!(false));
    assert_eq!(matched["data"]["windowMinimizedBefore"], json!(false));
    assert_eq!(matched["data"]["windowMinimizedAfter"], json!(false));
    assert_eq!(*fixture.state.name.lock().unwrap(), "wait-event-expected");
    let deadline = Instant::now() + Duration::from_secs(2);
    let events = loop {
        let page = runtime.run_tool(
            "observe.events",
            &json!({
                "sessionId": session_id, "refresh": false, "limit": 100,
            }),
        );
        assert_eq!(page["ok"], json!(true), "{page:?}");
        if page["data"]["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["property"] == json!("name"))
            && page["data"]["events"]
                .as_array()
                .unwrap()
                .iter()
                .any(|event| event["type"] == json!("uia_structure_changed"))
        {
            break page;
        }
        assert!(
            Instant::now() < deadline,
            "waiting consumed or lost native signals: {page:?}"
        );
        thread::sleep(Duration::from_millis(10));
    };
    assert!(
        events["data"]["events"]
            .as_array()
            .unwrap()
            .iter()
            .all(|event| event["seq"].is_u64())
    );

    // No property/structure event is raised for this mutation; periodic reading must still find it.
    let mutation = fixture.change_after_next_read("wait-periodic-expected", false);
    let periodic = runtime.run_tool(
        "observe.waitFor",
        &json!({
            "sessionId": session_id, "condition": "uia_present",
            "query": {"name": "wait-periodic-expected"}, "timeoutMs": 3000,
            "intervalMs": 50, "eventFallbackMs": 150,
        }),
    );
    mutation.join().unwrap().unwrap();
    assert_eq!(periodic["ok"], json!(true), "{periodic:?}");
    assert!(
        periodic["data"]["periodicRechecks"].as_u64().unwrap() >= 1,
        "{periodic:?}"
    );
    assert_eq!(periodic["data"]["nativeEventWakeups"], json!(0));
    assert_eq!(periodic["data"]["conditionVerified"], json!(true));
    assert_eq!(periodic["data"]["verified"], json!(false));
    assert_eq!(
        *fixture.state.name.lock().unwrap(),
        "wait-periodic-expected"
    );

    // A genuine signal for an unrelated Name must not fulfill the requested condition.
    let mutation = fixture.change_after_next_read("wait-unrelated-name", true);
    let unrelated = runtime.run_tool(
        "observe.waitFor",
        &json!({
            "sessionId": session_id, "condition": "uia_present",
            "query": {"name": "wait-never-present"}, "timeoutMs": 500,
            "intervalMs": 50, "eventFallbackMs": 1000,
        }),
    );
    mutation.join().unwrap().unwrap();
    assert_eq!(
        unrelated["error"]["code"],
        json!("timeout"),
        "{unrelated:?}"
    );
    assert!(
        unrelated["evidence"]["nativeEventWakeups"]
            .as_u64()
            .unwrap()
            >= 1,
        "{unrelated:?}"
    );
    assert_eq!(unrelated["evidence"]["conditionVerified"], json!(false));
    assert_eq!(unrelated["evidence"]["verified"], json!(false));
    assert_eq!(
        unrelated["evidence"]["lastObservation"]["observationCompleted"],
        json!(true)
    );
    assert_eq!(
        unrelated["evidence"]["lastObservation"]["observationStatus"],
        json!("not_found")
    );

    let stop_runtime = Arc::clone(&runtime);
    let stop_id = session_id.clone();
    let stopping = fixture.after_next_name_read(move || {
        Ok(stop_runtime.run_tool("observe.stop", &json!({"sessionId": stop_id})))
    });
    let cancelled = runtime.run_tool(
        "observe.waitFor",
        &json!({
            "sessionId": session_id, "condition": "uia_present",
            "query": {"name": "wait-never-present"}, "timeoutMs": 3000,
            "intervalMs": 50, "eventFallbackMs": 2000,
        }),
    );
    let stopped = stopping.join().unwrap().unwrap();
    assert_eq!(stopped["ok"], json!(true), "{stopped:?}");
    assert_eq!(
        stopped["data"]["nativeHandlerRemovalAcknowledged"],
        json!(true)
    );
    assert_eq!(
        cancelled["error"]["code"],
        json!("observation_cancelled"),
        "{cancelled:?}"
    );
    assert_eq!(cancelled["evidence"]["conditionVerified"], json!(false));
    assert_eq!(cancelled["evidence"]["verified"], json!(false));
    assert_eq!(cancelled["evidence"]["nativeEventsConsumed"], json!(false));
    assert!(cancelled["evidence"].get("lastObservation").is_some());

    let ttl_start = runtime.run_tool(
        "observe.start",
        &json!({
            "includeUiaEvents": true, "includeWindowSummary": false,
            "windowHandleHash": hash, "ttlMs": 1000,
        }),
    );
    assert_eq!(ttl_start["ok"], json!(true), "{ttl_start:?}");
    let expired = runtime.run_tool(
        "observe.waitFor",
        &json!({
            "sessionId": ttl_start["data"]["sessionId"], "condition": "uia_present",
            "query": {"name": "wait-never-present"}, "timeoutMs": 3000,
            "intervalMs": 50, "eventFallbackMs": 2000,
        }),
    );
    assert_eq!(
        expired["error"]["code"],
        json!("observation_cancelled"),
        "{expired:?}"
    );
    assert_eq!(expired["evidence"]["conditionVerified"], json!(false));
    assert_eq!(expired["evidence"]["verified"], json!(false));
    let deadline = Instant::now() + Duration::from_secs(2);
    while super::registry_status()["retainedRegistrationTargets"] != json!(0)
        && Instant::now() < deadline
    {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        super::registry_status()["retainedRegistrationTargets"],
        json!(0)
    );
    let before_cleanup = SessionSnapshot::capture();
    let input_before_cleanup = last_input_tick();
    let target_was_foreground = before_cleanup.foreground == Some(fixture.hwnd.0 as isize);
    fixture.finish();
    let after = SessionSnapshot::capture();
    eprintln!(
        "Native wait acceptance: target={hash}; foreground/cursor {before:?} -> before fixture cleanup {before_cleanup:?} -> {after:?}; input ticks {input_before:?} -> {input_before_cleanup:?} -> {:?}; targetWasForegroundBeforeCleanup={target_was_foreground}; matched native wakeups={}; periodic rechecks={}; unrelated native wakeups={}; stop and TTL cancelled; handlers removed.",
        last_input_tick(),
        matched["data"]["nativeEventWakeups"],
        periodic["data"]["periodicRechecks"],
        unrelated["evidence"]["nativeEventWakeups"],
    );
    assert_eq!(
        after, before,
        "native wait fixture changed session endpoints"
    );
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
    assert_eq!(status["cancellationReason"], json!("explicit_close"));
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
    assert_eq!(
        ttl.status()["cancellationReason"],
        json!("session_ttl_expired")
    );
    assert_eq!(ttl.status()["ttlExpired"], json!(true));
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
