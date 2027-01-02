//! Real UIA server-to-client acceptance on a test-owned, non-activating window.
//! The full simple provider exposes WM_GETOBJECT; the host provider is not an event source.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use windows::Win32::Foundation::{E_NOTIMPL, HINSTANCE, HWND, LPARAM, LRESULT, SysAllocStringLen, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    IRawElementProviderSimple, IRawElementProviderSimple_Impl, IToggleProvider, IToggleProvider_Impl,
    IValueProvider, IValueProvider_Impl, ISelectionItemProvider, ISelectionItemProvider_Impl,
    IRangeValueProvider, IRangeValueProvider_Impl,
    IExpandCollapseProvider, IExpandCollapseProvider_Impl, ExpandCollapseState,
    ExpandCollapseState_Collapsed, ExpandCollapseState_Expanded,
    ExpandCollapseState_PartiallyExpanded, ExpandCollapseState_LeafNode,
    ProviderOptions, ProviderOptions_ServerSideProvider, ProviderOptions_UseComThreading,
    StructureChangeType_ChildrenInvalidated, ToggleState, ToggleState_Off, ToggleState_On,
    UIA_ControlTypePropertyId, UIA_CustomControlTypeId,
    UIA_IsContentElementPropertyId, UIA_IsControlElementPropertyId, UIA_IsEnabledPropertyId,
    UIA_IsOffscreenPropertyId, UIA_IsPasswordPropertyId, UIA_NamePropertyId,
    UIA_NativeWindowHandlePropertyId, UIA_PATTERN_ID, UIA_PROPERTY_ID, UIA_TogglePatternId,
    UIA_SelectionItemPatternId, UIA_ToggleToggleStatePropertyId, UIA_ValuePatternId, UIA_ValueValuePropertyId,
    UIA_ExpandCollapsePatternId, UIA_ExpandCollapseExpandCollapseStatePropertyId,
    UIA_RangeValuePatternId, UIA_RangeValueValuePropertyId, UIA_RangeValueMinimumPropertyId,
    UIA_RangeValueMaximumPropertyId, UIA_RangeValueSmallChangePropertyId,
    UIA_RangeValueLargeChangePropertyId, UIA_RangeValueIsReadOnlyPropertyId,
    UiaDisconnectProvider, UiaHostProviderFromHwnd, UiaRaiseAutomationPropertyChangedEvent,
    UiaRaiseStructureChangedEvent, UiaReturnRawElementProvider, UiaRootObjectId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA,
    GetWindowLongPtrW, HWND_BOTTOM, IsWindow, MSG, PM_REMOVE, PeekMessageW, RegisterClassW,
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

struct StateReadGate {
    entered: mpsc::Sender<Instant>,
    release: mpsc::Receiver<()>,
}

struct ProviderState {
    hwnd: AtomicIsize,
    name: Mutex<String>,
    name_reads: AtomicUsize,
    enabled: AtomicBool,
    offscreen: AtomicBool,
    offscreen_reads: AtomicUsize,
    selected: AtomicI32,
    selected_reads: AtomicUsize,
    selection_actions: AtomicUsize,
    value: Mutex<String>,
    value_reads: AtomicUsize,
    value_writes: AtomicUsize,
    value_supported: AtomicBool,
    value_read_error: AtomicBool,
    value_null: AtomicBool,
    value_read_gate: Mutex<Option<StateReadGate>>,
    protection: AtomicI32,
    ignore_write: AtomicBool,
    toggle_state: AtomicI32,
    toggle_reads: AtomicUsize,
    toggle_calls: AtomicUsize,
    toggle_read_gate: Mutex<Option<StateReadGate>>,
    expansion_state: AtomicI32,
    expansion_reads: AtomicUsize,
    expansion_actions: AtomicUsize,
    expansion_read_error: AtomicBool,
    expansion_read_gate: Mutex<Option<StateReadGate>>,
    range_value: Mutex<f64>,
    range_reads: AtomicUsize,
    range_writes: AtomicUsize,
    range_supported: AtomicBool,
    range_read_error: AtomicBool,
    range_minimum_read_error: AtomicBool,
    range_read_only: AtomicBool,
    range_read_only_error: AtomicBool,
    range_accept_write: AtomicBool,
    range_fail_value_after_write: AtomicBool,
}

#[implement(IRawElementProviderSimple, IValueProvider, IToggleProvider, ISelectionItemProvider, IExpandCollapseProvider, IRangeValueProvider)]
struct FixtureProvider {
    state: Arc<ProviderState>,
}

impl IRawElementProviderSimple_Impl for FixtureProvider_Impl {
    fn ProviderOptions(&self) -> windows::core::Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
    }

    fn GetPatternProvider(&self, pattern: UIA_PATTERN_ID) -> windows::core::Result<IUnknown> {
        if pattern == UIA_ValuePatternId && self.state.value_supported.load(Ordering::Acquire) {
            return self.to_interface::<IValueProvider>().cast();
        }
        if pattern == UIA_TogglePatternId {
            return self.to_interface::<IToggleProvider>().cast();
        }
        if pattern == UIA_SelectionItemPatternId {
            return self.to_interface::<ISelectionItemProvider>().cast();
        }
        if pattern == UIA_ExpandCollapsePatternId {
            return self.to_interface::<IExpandCollapseProvider>().cast();
        }
        if pattern == UIA_RangeValuePatternId && self.state.range_supported.load(Ordering::Acquire) {
            return self.to_interface::<IRangeValueProvider>().cast();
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
        } else if property == UIA_IsEnabledPropertyId {
            Ok(VARIANT::from(self.state.enabled.load(Ordering::Acquire)))
        } else if property == UIA_IsControlElementPropertyId || property == UIA_IsContentElementPropertyId {
            Ok(VARIANT::from(true))
        } else if property == UIA_IsOffscreenPropertyId {
            let offscreen = self.state.offscreen.load(Ordering::Acquire);
            self.state.offscreen_reads.fetch_add(1, Ordering::Release);
            Ok(VARIANT::from(offscreen))
        } else if property == UIA_IsPasswordPropertyId {
            match self.state.protection.load(Ordering::Acquire) {
                0 => Ok(VARIANT::from(false)),
                1 => Ok(VARIANT::from(true)),
                _ => Ok(VARIANT::default()),
            }
        } else if property == UIA_ValueValuePropertyId {
            IValueProvider_Impl::Value(self).map(VARIANT::from)
        } else if property == UIA_ExpandCollapseExpandCollapseStatePropertyId {
            self.ExpandCollapseState().map(|state| VARIANT::from(state.0))
        } else if property == UIA_RangeValueValuePropertyId {
            IRangeValueProvider_Impl::Value(self).map(VARIANT::from)
        } else if property == UIA_RangeValueMinimumPropertyId {
            IRangeValueProvider_Impl::Minimum(self).map(VARIANT::from)
        } else if property == UIA_RangeValueMaximumPropertyId {
            IRangeValueProvider_Impl::Maximum(self).map(VARIANT::from)
        } else if property == UIA_RangeValueSmallChangePropertyId {
            IRangeValueProvider_Impl::SmallChange(self).map(VARIANT::from)
        } else if property == UIA_RangeValueLargeChangePropertyId {
            IRangeValueProvider_Impl::LargeChange(self).map(VARIANT::from)
        } else if property == UIA_RangeValueIsReadOnlyPropertyId {
            IRangeValueProvider_Impl::IsReadOnly(self).map(|value| VARIANT::from(value.as_bool()))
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
        let value = self.state.value.lock().map_err(|_| Error::from_hresult(E_NOTIMPL))?.clone();
        let failed = self.state.value_read_error.load(Ordering::Acquire);
        let null = self.state.value_null.load(Ordering::Acquire);
        let gate = self.state.value_read_gate.lock()
            .map_err(|_| Error::from_hresult(E_NOTIMPL))?.take();
        // Copy the initial sample before publishing the read to mutation helpers.
        self.state.value_reads.fetch_add(1, Ordering::Release);
        if let Some(gate) = gate {
            gate.entered.send(Instant::now()).map_err(|_| Error::from_hresult(E_NOTIMPL))?;
            gate.release.recv_timeout(Duration::from_secs(3))
                .map_err(|_| Error::from_hresult(E_NOTIMPL))?;
        }
        if failed {
            Err(Error::from_hresult(windows::Win32::Foundation::E_FAIL))
        } else if null {
            Ok(BSTR::default())
        } else {
            // Allocate even an empty string; BSTR::from("") would manufacture a null sample.
            let text: Vec<u16> = value.encode_utf16().collect();
            let raw = unsafe { SysAllocStringLen(Some(&text)) }.into_raw();
            if raw.is_null() {
                Err(Error::from_hresult(windows::Win32::Foundation::E_OUTOFMEMORY))
            } else {
                Ok(unsafe { BSTR::from_raw(raw) })
            }
        }
    }

    fn IsReadOnly(&self) -> windows::core::Result<BOOL> {
        Ok(false.into())
    }
}

impl IRangeValueProvider_Impl for FixtureProvider_Impl {
    fn SetValue(&self, val: f64) -> windows::core::Result<()> {
        self.state.range_writes.fetch_add(1, Ordering::Release);
        if !self.state.range_accept_write.load(Ordering::Acquire) {
            return Err(Error::from_hresult(E_NOTIMPL));
        }
        *self.state.range_value.lock().map_err(|_| Error::from_hresult(E_NOTIMPL))? = val;
        if self.state.range_fail_value_after_write.load(Ordering::Acquire) {
            self.state.range_read_error.store(true, Ordering::Release);
        }
        Ok(())
    }

    fn Value(&self) -> windows::core::Result<f64> {
        let value = *self.state.range_value.lock().map_err(|_| Error::from_hresult(E_NOTIMPL))?;
        let failed = self.state.range_read_error.load(Ordering::Acquire);
        // Publish after copying the sample, so mutations cannot turn the initial nonmatch into a match.
        self.state.range_reads.fetch_add(1, Ordering::Release);
        if failed {
            Err(Error::from_hresult(windows::Win32::Foundation::E_FAIL))
        } else {
            Ok(value)
        }
    }

    fn IsReadOnly(&self) -> windows::core::Result<BOOL> {
        if self.state.range_read_only_error.load(Ordering::Acquire) {
            Err(Error::from_hresult(windows::Win32::Foundation::E_FAIL))
        } else {
            Ok(self.state.range_read_only.load(Ordering::Acquire).into())
        }
    }
    fn Maximum(&self) -> windows::core::Result<f64> { Ok(100.0) }
    fn Minimum(&self) -> windows::core::Result<f64> {
        if self.state.range_minimum_read_error.load(Ordering::Acquire) {
            Err(Error::from_hresult(windows::Win32::Foundation::E_FAIL))
        } else {
            Ok(0.0)
        }
    }
    fn LargeChange(&self) -> windows::core::Result<f64> { Ok(10.0) }
    fn SmallChange(&self) -> windows::core::Result<f64> { Ok(1.0) }
}

impl IToggleProvider_Impl for FixtureProvider_Impl {
    fn Toggle(&self) -> windows::core::Result<()> {
        self.state.toggle_calls.fetch_add(1, Ordering::Release);
        let _ = self.state.toggle_state.try_update(Ordering::AcqRel, Ordering::Acquire, |state| {
            Some(if state == ToggleState_Off.0 { ToggleState_On.0 } else { ToggleState_Off.0 })
        });
        Ok(())
    }

    fn ToggleState(&self) -> windows::core::Result<ToggleState> {
        let current = ToggleState(self.state.toggle_state.load(Ordering::Acquire));
        let gate = self.state.toggle_read_gate.lock()
            .map_err(|_| Error::from_hresult(E_NOTIMPL))?.take();
        // The mutation helper runs only after the negative sample has been copied.
        self.state.toggle_reads.fetch_add(1, Ordering::Release);
        if let Some(gate) = gate {
            gate.entered.send(Instant::now()).map_err(|_| Error::from_hresult(E_NOTIMPL))?;
            gate.release.recv_timeout(Duration::from_secs(3))
                .map_err(|_| Error::from_hresult(E_NOTIMPL))?;
        }
        Ok(current)
    }
}

impl IExpandCollapseProvider_Impl for FixtureProvider_Impl {
    fn Expand(&self) -> windows::core::Result<()> {
        self.state.expansion_actions.fetch_add(1, Ordering::Release);
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn Collapse(&self) -> windows::core::Result<()> {
        self.state.expansion_actions.fetch_add(1, Ordering::Release);
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn ExpandCollapseState(&self) -> windows::core::Result<ExpandCollapseState> {
        let current = ExpandCollapseState(self.state.expansion_state.load(Ordering::Acquire));
        let failed = self.state.expansion_read_error.load(Ordering::Acquire);
        let gate = self.state.expansion_read_gate.lock()
            .map_err(|_| Error::from_hresult(E_NOTIMPL))?.take();
        self.state.expansion_reads.fetch_add(1, Ordering::Release);
        if let Some(gate) = gate {
            gate.entered.send(Instant::now()).map_err(|_| Error::from_hresult(E_NOTIMPL))?;
            gate.release.recv_timeout(Duration::from_secs(3))
                .map_err(|_| Error::from_hresult(E_NOTIMPL))?;
        }
        if failed {
            Err(Error::from_hresult(windows::Win32::Foundation::E_FAIL))
        } else {
            Ok(current)
        }
    }
}

impl ISelectionItemProvider_Impl for FixtureProvider_Impl {
    fn Select(&self) -> windows::core::Result<()> {
        self.state.selection_actions.fetch_add(1, Ordering::Release);
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn AddToSelection(&self) -> windows::core::Result<()> {
        self.state.selection_actions.fetch_add(1, Ordering::Release);
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn RemoveFromSelection(&self) -> windows::core::Result<()> {
        self.state.selection_actions.fetch_add(1, Ordering::Release);
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn IsSelected(&self) -> windows::core::Result<BOOL> {
        let selected = self.state.selected.load(Ordering::Acquire);
        self.state.selected_reads.fetch_add(1, Ordering::Release);
        // UIA obtains pattern properties through the pattern provider, not GetPropertyValue.
        match selected {
            0 | 1 => Ok(BOOL::from(selected == 1)),
            2 => Err(Error::from_hresult(windows::Win32::Foundation::E_FAIL)),
            _ => Err(Error::from_hresult(E_NOTIMPL)),
        }
    }

    fn SelectionContainer(&self) -> windows::core::Result<IRawElementProviderSimple> {
        Err(Error::from_hresult(E_NOTIMPL))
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
    ChangeValue(String, bool, mpsc::Sender<Result<(), String>>),
    ChangeToggle(ToggleState, bool, mpsc::Sender<Result<(), String>>),
    ChangeExpansion(ExpandCollapseState, bool, mpsc::Sender<Result<(), String>>),
    EnableNamedControl(String, mpsc::Sender<Result<(), String>>),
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
        if let Ok(command) = commands.try_recv() {
            match command {
                FixtureCommand::ChangeName(name, raise_events, reply) => {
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
                FixtureCommand::EnableNamedControl(name, reply) => {
                    let old = state.enabled.swap(true, Ordering::AcqRel);
                    *state.name.lock().map_err(|_| "fixture name mutex poisoned")? = name;
                    let result = unsafe {
                        UiaRaiseAutomationPropertyChangedEvent(
                            &resources.context.provider,
                            UIA_IsEnabledPropertyId,
                            &VARIANT::from(old),
                            &VARIANT::from(true),
                        )
                    }.map_err(|error| format!("raise fixture enabled event: {error}"));
                    let _ = reply.send(result);
                }
                FixtureCommand::ChangeValue(value, raise_events, reply) => {
                    let old = {
                        let mut current = state.value.lock().map_err(|_| "fixture value mutex poisoned")?;
                        std::mem::replace(&mut *current, value.clone())
                    };
                    let result = if raise_events {
                        unsafe {
                            UiaRaiseAutomationPropertyChangedEvent(
                                &resources.context.provider, UIA_ValueValuePropertyId,
                                &VARIANT::from(old.as_str()), &VARIANT::from(value.as_str()),
                            )
                        }.map_err(|error| format!("raise fixture value event: {error}"))
                    } else {
                        Ok(())
                    };
                    let _ = reply.send(result);
                }
                FixtureCommand::ChangeToggle(current, raise_events, reply) => {
                    let old = state.toggle_state.swap(current.0, Ordering::AcqRel);
                    let result = if raise_events {
                        unsafe {
                            UiaRaiseAutomationPropertyChangedEvent(
                                &resources.context.provider,
                                UIA_ToggleToggleStatePropertyId,
                                &VARIANT::from(old),
                                &VARIANT::from(current.0),
                            )
                        }.map_err(|error| format!("raise fixture toggle event: {error}"))
                    } else {
                        Ok(())
                    };
                    let _ = reply.send(result);
                }
                FixtureCommand::ChangeExpansion(current, raise_events, reply) => {
                    let old = state.expansion_state.swap(current.0, Ordering::AcqRel);
                    let result = if raise_events {
                        unsafe {
                            UiaRaiseAutomationPropertyChangedEvent(
                                &resources.context.provider,
                                UIA_ExpandCollapseExpandCollapseStatePropertyId,
                                &VARIANT::from(old), &VARIANT::from(current.0),
                            )
                        }.map_err(|error| format!("raise fixture expansion event: {error}"))
                    } else {
                        Ok(())
                    };
                    let _ = reply.send(result);
                }
            }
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
            enabled: AtomicBool::new(true),
            offscreen: AtomicBool::new(false),
            offscreen_reads: AtomicUsize::new(0),
            selected: AtomicI32::new(-1),
            selected_reads: AtomicUsize::new(0),
            selection_actions: AtomicUsize::new(0),
            value: Mutex::new("initial".to_string()),
            value_reads: AtomicUsize::new(0),
            value_writes: AtomicUsize::new(0),
            value_supported: AtomicBool::new(true),
            value_read_error: AtomicBool::new(false),
            value_null: AtomicBool::new(false),
            value_read_gate: Mutex::new(None),
            protection: AtomicI32::new(0),
            ignore_write: AtomicBool::new(false),
            toggle_state: AtomicI32::new(ToggleState_Off.0),
            toggle_reads: AtomicUsize::new(0),
            toggle_calls: AtomicUsize::new(0),
            toggle_read_gate: Mutex::new(None),
            expansion_state: AtomicI32::new(ExpandCollapseState_Collapsed.0),
            expansion_reads: AtomicUsize::new(0),
            expansion_actions: AtomicUsize::new(0),
            expansion_read_error: AtomicBool::new(false),
            expansion_read_gate: Mutex::new(None),
            range_value: Mutex::new(25.0),
            range_reads: AtomicUsize::new(0),
            range_writes: AtomicUsize::new(0),
            range_supported: AtomicBool::new(true),
            range_read_error: AtomicBool::new(false),
            range_minimum_read_error: AtomicBool::new(false),
            range_read_only: AtomicBool::new(true),
            range_read_only_error: AtomicBool::new(false),
            range_accept_write: AtomicBool::new(false),
            range_fail_value_after_write: AtomicBool::new(false),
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

    fn change_toggle(&self, current: ToggleState, raise_events: bool) {
        let (reply, receive) = mpsc::channel();
        self.commands.send(FixtureCommand::ChangeToggle(current, raise_events, reply)).unwrap();
        receive.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
    }

    fn change_toggle_after_next_read(
        &self, current: ToggleState, raise_events: bool,
    ) -> thread::JoinHandle<Result<(), String>> {
        let state = Arc::clone(&self.state);
        let reads = state.toggle_reads.load(Ordering::Acquire);
        let commands = self.commands.clone();
        thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(2);
            while state.toggle_reads.load(Ordering::Acquire) == reads && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            if state.toggle_reads.load(Ordering::Acquire) == reads {
                return Err("UIA waiter did not perform the expected initial ToggleState read".into());
            }
            let (reply, receive) = mpsc::channel();
            commands.send(FixtureCommand::ChangeToggle(current, raise_events, reply))
                .map_err(|error| error.to_string())?;
            receive.recv_timeout(Duration::from_secs(2)).map_err(|error| error.to_string())?
        })
    }

    fn delay_next_toggle_read(&self, hold_for: Duration) -> thread::JoinHandle<Result<Duration, String>> {
        let (entered, receive_entered) = mpsc::channel();
        let (release, receive_release) = mpsc::channel();
        let mut gate = self.state.toggle_read_gate.lock().unwrap();
        assert!(gate.is_none(), "a ToggleState read gate is already armed");
        *gate = Some(StateReadGate { entered, release: receive_release });
        thread::spawn(move || {
            let started = receive_entered.recv_timeout(Duration::from_secs(2))
                .map_err(|error| format!("ToggleState read gate was not entered: {error}"))?;
            let release_at = started + hold_for;
            loop {
                let remaining = release_at.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                // The provider has entered its synchronous read; this enforces its minimum duration.
                thread::park_timeout(remaining);
            }
            release.send(()).map_err(|error| error.to_string())?;
            Ok(started.elapsed())
        })
    }

    fn change_value_after_next_read(
        &self, value: &str, raise_events: bool,
    ) -> thread::JoinHandle<Result<(), String>> {
        let state = Arc::clone(&self.state);
        let reads = state.value_reads.load(Ordering::Acquire);
        let commands = self.commands.clone();
        let value = value.to_owned();
        thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(2);
            while state.value_reads.load(Ordering::Acquire) == reads && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            if state.value_reads.load(Ordering::Acquire) == reads {
                return Err("UIA waiter did not perform the expected initial Value read".into());
            }
            let (reply, receive) = mpsc::channel();
            commands.send(FixtureCommand::ChangeValue(value, raise_events, reply))
                .map_err(|error| error.to_string())?;
            receive.recv_timeout(Duration::from_secs(2)).map_err(|error| error.to_string())?
        })
    }

    fn delay_next_value_read(&self, hold_for: Duration) -> thread::JoinHandle<Result<Duration, String>> {
        let (entered, receive_entered) = mpsc::channel();
        let (release, receive_release) = mpsc::channel();
        let mut gate = self.state.value_read_gate.lock().unwrap();
        assert!(gate.is_none(), "a Value read gate is already armed");
        *gate = Some(StateReadGate { entered, release: receive_release });
        thread::spawn(move || {
            let started = receive_entered.recv_timeout(Duration::from_secs(2))
                .map_err(|error| format!("Value read gate was not entered: {error}"))?;
            let release_at = started + hold_for;
            loop {
                let remaining = release_at.saturating_duration_since(Instant::now());
                if remaining.is_zero() { break; }
                thread::park_timeout(remaining);
            }
            release.send(()).map_err(|error| error.to_string())?;
            Ok(started.elapsed())
        })
    }

    fn after_next_expansion_read<T: Send + 'static>(
        &self, action: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> thread::JoinHandle<Result<T, String>> {
        let state = Arc::clone(&self.state);
        let reads = state.expansion_reads.load(Ordering::Acquire);
        thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(2);
            while state.expansion_reads.load(Ordering::Acquire) == reads && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            if state.expansion_reads.load(Ordering::Acquire) == reads {
                return Err("UIA waiter did not perform the expected initial expansion read".into());
            }
            action()
        })
    }

    fn change_expansion_after_next_read(
        &self, current: ExpandCollapseState, raise_events: bool,
    ) -> thread::JoinHandle<Result<(), String>> {
        let commands = self.commands.clone();
        self.after_next_expansion_read(move || {
            let (reply, receive) = mpsc::channel();
            commands.send(FixtureCommand::ChangeExpansion(current, raise_events, reply))
                .map_err(|error| error.to_string())?;
            receive.recv_timeout(Duration::from_secs(2)).map_err(|error| error.to_string())?
        })
    }

    fn delay_next_expansion_read(&self, hold_for: Duration) -> thread::JoinHandle<Result<Duration, String>> {
        let (entered, receive_entered) = mpsc::channel();
        let (release, receive_release) = mpsc::channel();
        let mut gate = self.state.expansion_read_gate.lock().unwrap();
        assert!(gate.is_none(), "an expansion read gate is already armed");
        *gate = Some(StateReadGate { entered, release: receive_release });
        thread::spawn(move || {
            let started = receive_entered.recv_timeout(Duration::from_secs(2))
                .map_err(|error| format!("Expansion read gate was not entered: {error}"))?;
            let release_at = started + hold_for;
            loop {
                let remaining = release_at.saturating_duration_since(Instant::now());
                if remaining.is_zero() { break; }
                thread::park_timeout(remaining);
            }
            release.send(()).map_err(|error| error.to_string())?;
            Ok(started.elapsed())
        })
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

    fn try_finish(&mut self) -> Result<(), String> {
        self.stop.store(true, Ordering::Release);
        let Some(worker) = self.worker.as_ref() else {
            return Ok(());
        };
        let deadline = Instant::now() + Duration::from_secs(3);
        while !worker.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        if !worker.is_finished() {
            return Err("UIA fixture cleanup did not finish within three seconds".to_string());
        }
        self.worker.take().unwrap().join()
            .map_err(|_| "UIA fixture worker panicked during cleanup".to_string())?
    }

    fn finish(&mut self) {
        let outcome = self.try_finish();
        assert!(outcome.is_ok(), "UIA fixture cleanup failed: {outcome:?}");
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Err(error) = self.try_finish() {
            eprintln!("UIA fixture teardown failed: {error}");
        }
    }
}

fn complete_acceptance_after_cleanup<T>(
    outcome: std::thread::Result<T>, cleanup: impl FnOnce(),
) -> T {
    let cleanup = std::panic::catch_unwind(std::panic::AssertUnwindSafe(cleanup));
    match (outcome, cleanup) {
        (Err(original), _) => std::panic::resume_unwind(original),
        (Ok(_), Err(failure)) => std::panic::resume_unwind(failure),
        (Ok(value), Ok(())) => value,
    }
}

#[test]
fn acceptance_cleanup_runs_after_failure_without_replacing_the_original_assertion() {
    for cleanup_fails in [false, true] {
        let mut cleaned = false;
        let original = std::panic::catch_unwind(|| panic!("original acceptance failure"));
        let failure = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            complete_acceptance_after_cleanup(original, || {
                cleaned = true;
                assert!(!cleanup_fails, "independent cleanup failure");
            });
        })).unwrap_err();
        assert!(cleaned);
        assert_eq!(failure.downcast_ref::<&str>(), Some(&"original acceptance failure"));
    }
}

#[test]
fn acceptance_cleanup_failure_rejects_an_otherwise_successful_run() {
    assert_eq!(complete_acceptance_after_cleanup(Ok(7), || {}), 7);
    let failure = std::panic::catch_unwind(|| {
        complete_acceptance_after_cleanup(Ok(7), || panic!("independent cleanup failure"));
    }).unwrap_err();
    assert_eq!(failure.downcast_ref::<&str>(), Some(&"independent cleanup failure"));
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
    let started = Instant::now();
    let deadline = started + Duration::from_secs(5);
    let mut attempt = 0;
    while Instant::now() < deadline {
        attempt += 1;
        let first = SessionSnapshot::capture();
        let input_before = last_input_tick();
        let tick = input_before.unwrap_or_else(|| {
            eprintln!("UIA fixture quiet preflight={}", json!({
                "attempt":attempt,"elapsedMs":started.elapsed().as_millis() as u64,
                "foregroundBefore":first.foreground,"cursorBefore":first.cursor,
                "lastInputTickBefore":input_before,"fixtureCreated":false,
                "systemInputDispatched":false,"error":"missing_input_sample",
            }));
            panic!("missing input sample before UIA fixture");
        });
        thread::sleep(Duration::from_millis(500));
        let input_after = last_input_tick();
        let after = SessionSnapshot::capture();
        let stable = first.foreground.is_some()
            && first.cursor.is_some()
            && input_after == Some(tick)
            && after == first;
        eprintln!("UIA fixture quiet preflight={}", json!({
            "attempt":attempt,"elapsedMs":started.elapsed().as_millis() as u64,
            "foregroundBefore":first.foreground,"foregroundAfter":after.foreground,
            "cursorBefore":first.cursor,"cursorAfter":after.cursor,
            "lastInputTickBefore":input_before,"lastInputTickAfter":input_after,
            "foregroundSampleAvailable":first.foreground.is_some(),
            "cursorSampleAvailable":first.cursor.is_some(),
            "sessionEndpointsMatched":first == after,
            "inputTickMatched":input_after == Some(tick),
            "stable":stable,"fixtureCreated":false,"systemInputDispatched":false,
        }));
        if stable {
            return (first, tick);
        }
    }
    panic!("no stable foreground, cursor and input samples before starting UIA fixture");
}

#[test]
fn native_target_read_observes_state_and_opt_in_value_without_mutating_the_control() {
    let (before, _) = quiet_session_before_fixture();
    let mut fixture = Fixture::start();
    fixture.state.selected.store(0, Ordering::Release);
    let hash = hash_handle_from_hwnd(fixture.hwnd);
    let runtime = Runtime::new(RuntimeEnv::new());
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let resolved = runtime.run_tool("target.resolve", &json!({
            "kind":"uia", "windowHandleHash":hash, "timeoutMs":3000,
            "query":{"windowHandleHash":hash,"name":"uia-event-initial"}
        }));
        assert_eq!(resolved["ok"], true, "{resolved:?}");
        let id = resolved["data"]["targetId"].as_str().unwrap().to_string();
        *fixture.state.value.lock().unwrap() = "A😀中文".into();
        let reads = fixture.state.value_reads.load(Ordering::Acquire);
        let state = runtime.run_tool("target.read", &json!({"targetId":id,"timeoutMs":3000,"evidenceLevel":"standard"}));
        assert_eq!(state["ok"], true, "{state:?}");
        assert_eq!(fixture.state.value_reads.load(Ordering::Acquire), reads);
        for (key, expected) in [("isEnabled",json!(true)),("isOffscreen",json!(false)),
            ("isReadOnly",json!(false)),("isSelected",json!(false)),("toggleState",json!("off")),
            ("valueObservation",json!("not_requested")),("valueReadAttempted",json!(false))] {
            assert_eq!(state["data"][key], expected, "{state:?}");
        }
        assert!(state["data"].get("values").is_none());
        for (raw, expected) in [(ExpandCollapseState_Collapsed.0, "collapsed"),
            (ExpandCollapseState_Expanded.0, "expanded"),
            (ExpandCollapseState_PartiallyExpanded.0, "partiallyExpanded"),
            (ExpandCollapseState_LeafNode.0, "leafNode")] {
            fixture.state.expansion_state.store(raw, Ordering::Release);
            let read = runtime.run_tool("target.read", &json!({"targetId":id,"timeoutMs":3000,"evidenceLevel":"standard"}));
            assert_eq!(read["ok"], true, "{read:?}");
            assert_eq!(read["data"]["expansionState"], expected, "{read:?}");
        }
        for failed in [true, false] {
            fixture.state.expansion_read_error.store(failed, Ordering::Release);
            fixture.state.expansion_state.store(if failed { ExpandCollapseState_Collapsed.0 } else { 99 }, Ordering::Release);
            let read = runtime.run_tool("target.read", &json!({"targetId":id,"timeoutMs":3000,"evidenceLevel":"standard"}));
            assert_eq!(read["ok"], true, "{read:?}");
            assert_eq!(read["data"].get("expansionState"), Some(&Value::Null), "{read:?}");
        }
        fixture.state.expansion_read_error.store(false, Ordering::Release);
        fixture.state.expansion_state.store(ExpandCollapseState_Collapsed.0, Ordering::Release);
        assert_eq!(fixture.state.value_reads.load(Ordering::Acquire), reads);
        let value = runtime.run_tool("target.read", &json!({
            "targetId":id,"includeValue":true,"maxChars":3,"timeoutMs":3000,"evidenceLevel":"standard"
        }));
        assert_eq!(value["ok"], true, "{value:?}");
        assert!(fixture.state.value_reads.load(Ordering::Acquire) > reads);
        assert_eq!(value["data"]["values"], json!([{"text":"A😀中"}]));
        assert_eq!(value["data"]["valueLength"], 4);
        assert_eq!(value["data"]["valueTruncated"], true);
        assert_eq!(value["data"]["uiaReadIdentityMatched"], true);
        assert!(!value["evidence"].to_string().contains("A😀中"));
        let summary = runtime.run_tool("target.read", &json!({"targetId":id,"includeValue":true,"timeoutMs":3000}));
        assert_eq!(summary["ok"], true, "{summary:?}");
        let summary = crate::result::apply_evidence_level(summary, None, None);
        assert_eq!(summary["summary"]["valuesCount"], 1);
        assert!(!serde_json::to_string(&summary).unwrap().contains("A😀中"));
        *fixture.state.value.lock().unwrap() = String::new();
        let empty = runtime.run_tool("target.read", &json!({
            "targetId":id,"includeValue":true,"timeoutMs":3000,"evidenceLevel":"standard"
        }));
        assert_eq!(empty["ok"], true, "{empty:?}");
        assert_eq!(empty["data"]["valueObservation"], "observed");
        assert_eq!(empty["data"]["values"], json!([{"text":""}]));
        assert_eq!(fixture.state.value_writes.load(Ordering::Acquire), 0);
        assert_eq!(fixture.state.toggle_calls.load(Ordering::Acquire), 0);
        assert_eq!(fixture.state.selection_actions.load(Ordering::Acquire), 0);
        assert_eq!(fixture.state.expansion_actions.load(Ordering::Acquire), 0);
        let session = SessionSnapshot::capture().observation_since(before);
        assert_eq!(session.foreground_preserved, Some(true));
        assert_eq!(session.cursor_preserved, Some(true));
        id
    }));
    let id = complete_acceptance_after_cleanup(outcome, || fixture.finish());
    assert_eq!(fixture.state.hwnd.load(Ordering::Acquire), 0);
    let stale = runtime.run_tool("target.read", &json!({"targetId":id,"includeValue":true,"evidenceLevel":"standard"}));
    assert_eq!(stale["error"]["code"], "stale_target", "{stale:?}");
    assert_eq!(stale["evidence"]["valueReadAttempted"], false);
    assert!(!serde_json::to_string(&stale).unwrap().contains("A😀中"));
}

#[test]
fn native_target_read_range_value_preserves_failed_samples_without_default_zero() {
    let (before, input_before) = quiet_session_before_fixture();
    let mut fixture = Fixture::start();
    let hash = hash_handle_from_hwnd(fixture.hwnd);
    let runtime = Runtime::new(RuntimeEnv::new());
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let resolved = runtime.run_tool("target.resolve", &json!({
            "kind":"uia", "windowHandleHash":hash, "timeoutMs":3000,
            "query":{"nameExact":"uia-event-initial"}, "evidenceLevel":"standard",
        }));
        assert_eq!(resolved["ok"], true, "{resolved:?}");
        let id = resolved["data"]["targetId"].as_str().unwrap();
        let args = json!({
            "targetId":id, "includeRangeValue":true, "timeoutMs":3000, "evidenceLevel":"standard",
        });
        let observed = runtime.run_tool("target.read", &args);
        assert_eq!(observed["ok"], true, "{observed:?}");
        assert_eq!(observed["data"]["rangeValues"][0]["value"], 25.0, "{observed:?}");
        fixture.state.range_read_error.store(true, Ordering::Release);
        let failed = runtime.run_tool("target.read", &args);
        assert_eq!(failed["ok"], true, "{failed:?}");
        assert_eq!(failed["data"]["rangeValueReadAttempted"], true);
        assert_eq!(failed["data"]["rangeValueObservation"], "observed");
        let sample = &failed["data"]["rangeValues"][0];
        assert_eq!(sample.get("value"), Some(&Value::Null), "{failed:?}");
        // Other properties remain independently readable when only Value fails.
        assert_eq!(sample["minimum"], 0.0);
        assert_eq!(sample["maximum"], 100.0);
        assert_eq!(sample["smallChange"], 1.0);
        assert_eq!(sample["largeChange"], 10.0);
        assert_eq!(sample["isReadOnly"], true);
        fixture.state.range_read_error.store(false, Ordering::Release);
        *fixture.state.range_value.lock().unwrap() = 0.0;
        let zero = runtime.run_tool("target.read", &args);
        assert_eq!(zero["ok"], true, "{zero:?}");
        assert_eq!(zero["data"]["rangeValues"][0]["value"], 0.0, "{zero:?}");

        fixture.state.range_read_only.store(false, Ordering::Release);
        fixture.state.range_minimum_read_error.store(true, Ordering::Release);
        let missing_minimum = runtime.run_tool("target.read", &args);
        assert_eq!(missing_minimum["ok"], true, "{missing_minimum:?}");
        let sample = &missing_minimum["data"]["rangeValues"][0];
        assert_eq!(sample.get("minimum"), Some(&Value::Null), "{missing_minimum:?}");
        assert_eq!(sample["value"], 0.0);
        assert_eq!(sample["maximum"], 100.0);
        assert_eq!(sample["isReadOnly"], false);
        let write = json!({
            "targetId":id, "action":"setRangeValue", "rangeValue":0.0,
            "executionMode":"semantic", "timeoutMs":3000, "evidenceLevel":"standard",
        });
        let blocked = runtime.run_tool("action.interact", &write);
        assert_eq!(blocked["error"]["code"], "provider_unavailable", "{blocked:?}");
        assert_eq!(blocked["evidence"]["dispatched"], false, "{blocked:?}");
        assert_eq!(blocked["evidence"]["rangeValueSetAcknowledged"], false);
        assert_eq!(fixture.state.range_writes.load(Ordering::Acquire), 0);

        fixture.state.range_minimum_read_error.store(false, Ordering::Release);
        fixture.state.range_read_only_error.store(true, Ordering::Release);
        let missing_read_only = runtime.run_tool("target.read", &args);
        assert_eq!(missing_read_only["ok"], true, "{missing_read_only:?}");
        let sample = &missing_read_only["data"]["rangeValues"][0];
        assert_eq!(sample.get("isReadOnly"), Some(&Value::Null), "{missing_read_only:?}");
        assert_eq!(sample["minimum"], 0.0);
        assert_eq!(sample["value"], 0.0);
        let blocked = runtime.run_tool("action.interact", &write);
        assert_eq!(blocked["error"]["code"], "provider_unavailable", "{blocked:?}");
        assert_eq!(blocked["evidence"]["dispatched"], false, "{blocked:?}");
        assert_eq!(blocked["evidence"]["rangeValueSetAcknowledged"], false);
        assert_eq!(fixture.state.range_writes.load(Ordering::Acquire), 0);

        fixture.state.range_read_only_error.store(false, Ordering::Release);
        fixture.state.range_accept_write.store(true, Ordering::Release);
        fixture.state.range_fail_value_after_write.store(true, Ordering::Release);
        let acknowledged = runtime.run_tool("action.interact", &write);
        assert_eq!(acknowledged["ok"], true, "{acknowledged:?}");
        for payload in [&acknowledged["data"], &acknowledged["evidence"]] {
            assert_eq!(payload["dispatched"], true, "{acknowledged:?}");
            assert_eq!(payload["rangeValueSetAcknowledged"], true);
            assert_eq!(payload["rangeValueReadBefore"], "observed");
            assert_eq!(payload["rangeValueReadAfter"], "read_failed");
            assert_eq!(payload["expectedRangeValueObserved"], Value::Null);
            assert_eq!(payload["rangeValueChangeObserved"], Value::Null);
            assert_eq!(payload["rangeValueVerified"], false);
            assert_eq!(payload["verified"], false);
        }
        // Only this opt-in provider call mutates the fixture; no system input is dispatched.
        assert_eq!(fixture.state.range_writes.load(Ordering::Acquire), 1);
        assert_eq!(*fixture.state.range_value.lock().unwrap(), 0.0);
        assert_eq!(fixture.state.value_writes.load(Ordering::Acquire), 0);
        assert_eq!(fixture.state.toggle_calls.load(Ordering::Acquire), 0);
        assert_eq!(fixture.state.selection_actions.load(Ordering::Acquire), 0);
        assert_eq!(fixture.state.expansion_actions.load(Ordering::Acquire), 0);
    }));
    complete_acceptance_after_cleanup(outcome, || {
        fixture.finish();
        assert!(fixture.worker.is_none());
        assert_eq!(fixture.state.hwnd.load(Ordering::Acquire), 0);
        assert!(!unsafe { IsWindow(Some(fixture.hwnd)) }.as_bool());
        assert_eq!(SessionSnapshot::capture(), before, "session endpoints changed during range read acceptance");
        assert_eq!(last_input_tick(), Some(input_before), "input tick changed during range read acceptance");
    });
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
fn native_toggle_wait_reads_expected_state_without_dispatch_and_rejects_late_matches() {
    let (before, input_before) = quiet_session_before_fixture();
    let mut fixture = Fixture::start();
    let hash = hash_handle_from_hwnd(fixture.hwnd);
    let runtime = Runtime::new(RuntimeEnv::new());
    let mut cleanup_session = None;
    let check_session = |stage: &str, fixture: &Fixture| {
        let checkpoint = SessionSnapshot::capture();
        let observation = checkpoint.observation_since(before);
        let input = last_input_tick();
        let toggle_calls = fixture.state.toggle_calls.load(Ordering::Acquire);
        let value_writes = fixture.state.value_writes.load(Ordering::Acquire);
        let target_foreground = checkpoint.foreground == Some(fixture.hwnd.0 as isize);
        eprintln!(
            "UIA toggle wait {stage}: toggleCalls={toggle_calls} valueWrites={value_writes} {observation:?} inputTicks={input_before}->{input:?} targetForeground={target_foreground}"
        );
        assert_eq!(observation.foreground_preserved, Some(true), "{stage}");
        assert_eq!(observation.cursor_preserved, Some(true), "{stage}");
        assert_eq!(input, Some(input_before), "{stage}");
        assert!(!target_foreground, "{stage}");
        assert_eq!(toggle_calls, 0, "{stage}");
        assert_eq!(value_writes, 0, "{stage}");
    };
    let record_receipt = |stage: &str, receipt: &JsonObject| {
        let checkpoint = SessionSnapshot::capture();
        eprintln!("UIA toggle wait receipt={}", json!({
            "stage":stage, "receipt":receipt,
            "foregroundBefore":before.foreground, "foregroundAfter":checkpoint.foreground,
            "cursorBefore":before.cursor, "cursorAfter":checkpoint.cursor,
            "lastInputTickBefore":input_before, "lastInputTickAfter":last_input_tick(),
            "toggleCalls":fixture.state.toggle_calls.load(Ordering::Acquire),
            "valueWrites":fixture.state.value_writes.load(Ordering::Acquire),
            "targetForeground":checkpoint.foreground == Some(fixture.hwnd.0 as isize),
            "systemInputDispatched":false, "strictSessionAcceptancePerformed":false,
        }));
    };
    let check_read = |observation: &Value, expected: &str, raw_state: i32| {
        assert_eq!(observation["observationCompleted"], true, "{observation}");
        assert_eq!(observation["observationStatus"], "state_read", "{observation}");
        assert_eq!(observation["toggleState"], expected, "{observation}");
        assert_eq!(observation["toggleStateObservation"]["readAttempted"], true);
        assert_eq!(observation["toggleStateObservation"]["readCompleted"], true);
        assert_eq!(observation["toggleStateObservation"]["rawState"], raw_state);
        assert_eq!(observation["toggleStateObservation"]["hresult"], Value::Null);
    };
    let check_wait = |payload: &Value, expected: &str, observed: &str, matched: bool| {
        assert_eq!(payload["expectedToggleState"], expected, "{payload}");
        assert_eq!(payload["toggleState"], observed, "{payload}");
        assert_eq!(payload["conditionVerified"], matched, "{payload}");
        assert_eq!(payload["matched"], matched, "{payload}");
        assert_eq!(payload["verified"], false, "{payload}");
        assert_eq!(payload["dispatched"], false, "{payload}");
        assert_eq!(payload["nativeEventsConsumed"], false, "{payload}");
        assert_eq!(
            payload["waitRoute"],
            "uia-native-events-with-periodic-recheck",
            "{payload}"
        );
        assert_eq!(
            payload["toggleStateObservation"]["method"],
            "IUIAutomationTogglePattern.CurrentToggleState"
        );
        for key in ["foregroundPreserved", "cursorPreserved"] {
            assert_eq!(payload[key], true, "{key}: {payload}");
        }
        for key in [
            "minimizedWakeAttempted",
            "windowMinimizedBefore",
            "windowMinimizedAfter",
            "captureAttempted",
            "captureProduced",
            "captureFrameReadbackCompleted",
            "captureOutputDelivered",
            "printWindowFallbackAttempted",
            "captureReliable",
        ] {
            assert_eq!(payload[key], false, "{key}: {payload}");
        }
        assert_eq!(payload["captureRoute"], "none");
        assert_eq!(payload["visualChangeObserved"], Value::Null);
    };
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert_eq!(
            fixture.state.toggle_state.load(Ordering::Acquire),
            ToggleState_Off.0
        );
        check_session("created with default off", &fixture);
        let start = runtime.run_tool(
            "observe.start",
            &json!({
                "includeUiaEvents": true, "includeWindowSummary": false,
                "windowHandleHash": hash, "ttlMs": 20000,
            }),
        );
        cleanup_session = start["data"]["sessionId"].as_str().map(str::to_string);
        record_receipt("subscription start", &start);
        assert_eq!(start["ok"], true, "{start:?}");
        assert_eq!(
            start["data"]["nativeUiaEvents"]["registrationAcknowledgements"],
            2
        );
        let session_id = start["data"]["sessionId"].as_str().unwrap();
        check_session("subscribed", &fixture);

        // The fixture copies off before the helper sends on and raises its property event.
        let mutation = fixture.change_toggle_after_next_read(ToggleState_On, true);
        let matched = runtime.run_tool(
            "observe.waitFor",
            &json!({
                "sessionId": session_id, "condition": "uia_toggle_state",
                "expectedToggleState": "on", "timeoutMs": 3000,
                "intervalMs": 50, "eventFallbackMs": 1000,
            }),
        );
        record_receipt("event matched on", &matched);
        mutation.join().unwrap().unwrap();
        assert_eq!(matched["ok"], true, "{matched:?}");
        assert!(matched["data"]["attempts"].as_u64().unwrap() >= 2, "{matched:?}");
        assert!(
            matched["data"]["nativeEventWakeups"].as_u64().unwrap() >= 1,
            "{matched:?}"
        );
        for payload in [&matched["data"], &matched["evidence"]] {
            check_wait(payload, "on", "on", true);
        }
        check_read(&matched["data"]["lastObservation"], "on", ToggleState_On.0);
        assert_eq!(fixture.state.toggle_state.load(Ordering::Acquire), ToggleState_On.0);
        check_session("event matched on", &fixture);

        let deadline = Instant::now() + Duration::from_secs(2);
        let toggle_signal = loop {
            let page = runtime.run_tool(
                "observe.events",
                &json!({"sessionId": session_id, "refresh": false, "limit": 100}),
            );
            assert_eq!(page["ok"], true, "{page:?}");
            if let Some(signal) = page["data"]["events"].as_array().unwrap().iter()
                .find(|event| event["property"] == "toggleState")
            {
                break signal.clone();
            }
            assert!(Instant::now() < deadline, "toggle signal lost or consumed: {page:?}");
            thread::sleep(Duration::from_millis(10));
        };
        assert!(toggle_signal["seq"].is_u64(), "{toggle_signal}");
        assert_eq!(toggle_signal["eventSource"], "uia-native");
        assert_eq!(toggle_signal["verified"], false);

        // No event is raised for off; the periodic state read must discover this change.
        let mutation = fixture.change_toggle_after_next_read(ToggleState_Off, false);
        let periodic = runtime.run_tool(
            "observe.waitFor",
            &json!({
                "sessionId": session_id, "condition": "uia_toggle_state",
                "expectedToggleState": "off", "timeoutMs": 3000,
                "intervalMs": 50, "eventFallbackMs": 150,
            }),
        );
        record_receipt("periodic matched off", &periodic);
        mutation.join().unwrap().unwrap();
        assert_eq!(periodic["ok"], true, "{periodic:?}");
        assert!(periodic["data"]["periodicRechecks"].as_u64().unwrap() >= 1, "{periodic:?}");
        assert_eq!(periodic["data"]["nativeEventWakeups"], 0, "{periodic:?}");
        for payload in [&periodic["data"], &periodic["evidence"]] {
            check_wait(payload, "off", "off", true);
        }
        check_read(&periodic["data"]["lastObservation"], "off", ToggleState_Off.0);
        assert_eq!(fixture.state.toggle_state.load(Ordering::Acquire), ToggleState_Off.0);
        check_session("periodic matched off", &fixture);

        // A completed off read remains a valid negative observation when on times out.
        let mismatch = runtime.run_tool(
            "observe.waitFor",
            &json!({
                "sessionId": session_id, "condition": "uia_toggle_state",
                "expectedToggleState": "on", "timeoutMs": 500,
                "intervalMs": 50, "eventFallbackMs": 150,
            }),
        );
        record_receipt("valid off timed out", &mismatch);
        assert_eq!(mismatch["ok"], false, "{mismatch:?}");
        assert_eq!(mismatch["error"]["code"], "timeout", "{mismatch:?}");
        check_wait(&mismatch["evidence"], "on", "off", false);
        check_read(&mismatch["evidence"]["lastObservation"], "off", ToggleState_Off.0);
        assert!(mismatch["evidence"]["periodicRechecks"].as_u64().unwrap() >= 1);
        check_session("valid off timed out", &fixture);

        // Hold a synchronous matching read past the deadline; a late on cannot fulfill the wait.
        fixture.change_toggle(ToggleState_On, false);
        let late_hold = Duration::from_millis(1200);
        let release = fixture.delay_next_toggle_read(late_hold);
        let late = runtime.run_tool(
            "observe.waitFor",
            &json!({
                "sessionId": session_id, "condition": "uia_toggle_state",
                "expectedToggleState": "on", "timeoutMs": 800,
                "intervalMs": 50, "eventFallbackMs": 150,
            }),
        );
        record_receipt("late on timed out", &late);
        let held = release.join().unwrap().unwrap();
        assert!(held >= late_hold, "read gate released early: {held:?}");
        assert_eq!(late["ok"], false, "{late:?}");
        assert_eq!(late["error"]["code"], "timeout", "{late:?}");
        assert_eq!(late["evidence"]["attempts"], 1, "{late:?}");
        check_wait(&late["evidence"], "on", "on", false);
        check_read(&late["evidence"]["lastObservation"], "on", ToggleState_On.0);
        assert!(
            late["evidence"]["lastObservation"]["toggleStateObservation"]["elapsedMs"]
                .as_u64().unwrap() >= 1200,
            "{late:?}"
        );
        check_session("late on timed out", &fixture);

        let retained = runtime.run_tool(
            "observe.events",
            &json!({"sessionId": session_id, "cursor": 0, "refresh": false, "limit": 100}),
        );
        assert_eq!(retained["ok"], true, "{retained:?}");
        assert!(
            retained["data"]["events"].as_array().unwrap().contains(&toggle_signal),
            "waits removed or altered the native signal: {retained:?}"
        );
        json!({
            "target":hash, "eventWakeups":matched["data"]["nativeEventWakeups"],
            "periodicRechecks":periodic["data"]["periodicRechecks"],
            "mismatchStatus":mismatch["evidence"]["observationStatus"], "lateStatus":late["evidence"]["observationStatus"],
            "lateReadMs":late["evidence"]["lastObservation"]["toggleStateObservation"]["elapsedMs"],
            "heldMs":held.as_millis() as u64, "signalSeq":toggle_signal["seq"],
        })
    }));
    let acceptance_failed = outcome.is_err();
    let acceptance = complete_acceptance_after_cleanup(outcome, || {
        let before_cleanup = SessionSnapshot::capture();
        let input_before_cleanup = last_input_tick();
        let stopped = cleanup_session.as_ref().map(|session_id| {
            runtime.run_tool("observe.stop", &json!({"sessionId":session_id}))
        });
        let registry = super::registry_status();
        let after_stop = SessionSnapshot::capture();
        let input_after_stop = last_input_tick();
        // Observe fixture cleanup even when stop or an earlier acceptance assertion failed.
        let finished = fixture.try_finish();
        let after_cleanup = SessionSnapshot::capture();
        let input_after_cleanup = last_input_tick();
        let window_exists = unsafe { IsWindow(Some(fixture.hwnd)) }.as_bool();
        let handlers_removed = stopped.as_ref().is_none_or(|receipt| {
            receipt["ok"] == true
                && receipt["data"]["nativeHandlerRemovalAcknowledged"] == true
                && receipt["data"]["nativeUiaEvents"]["pendingHandlerCount"] == 0
        }) && registry["retainedRegistrationTargets"] == 0;
        let fixture_closed = finished.is_ok() && fixture.worker.is_none()
            && fixture.state.hwnd.load(Ordering::Acquire) == 0 && !window_exists;
        eprintln!("UIA toggle wait cleanup={}", json!({
            "acceptanceFailed":acceptance_failed, "stopAttempted":stopped.is_some(),
            "stopReceipt":stopped, "registry":registry, "handlersRemoved":handlers_removed,
            "fixtureCleanupError":finished.as_ref().err(),
            "fixtureThreadJoined":fixture.worker.is_none(), "fixtureWindowExists":window_exists,
            "fixtureHwndCleared":fixture.state.hwnd.load(Ordering::Acquire) == 0,
            "fixtureClosed":fixture_closed,
            "foregroundBeforeAcceptance":before.foreground, "cursorBeforeAcceptance":before.cursor,
            "lastInputTickBeforeAcceptance":input_before,
            "foregroundBeforeCleanup":before_cleanup.foreground, "cursorBeforeCleanup":before_cleanup.cursor,
            "lastInputTickBeforeCleanup":input_before_cleanup,
            "foregroundAfterStop":after_stop.foreground, "cursorAfterStop":after_stop.cursor,
            "lastInputTickAfterStop":input_after_stop,
            "foregroundAfterCleanup":after_cleanup.foreground, "cursorAfterCleanup":after_cleanup.cursor,
            "lastInputTickAfterCleanup":input_after_cleanup,
            "toggleCalls":fixture.state.toggle_calls.load(Ordering::Acquire),
            "valueWrites":fixture.state.value_writes.load(Ordering::Acquire),
            "systemInputDispatched":false, "strictSessionAcceptancePerformed":false,
        }));
        assert!(handlers_removed, "native handlers were not independently confirmed removed");
        assert!(fixture_closed, "fixture cleanup did not complete: {finished:?}");
        assert_eq!(after_stop, before, "session endpoints changed before fixture shutdown");
        assert_eq!(input_after_stop, Some(input_before), "input tick changed before fixture shutdown");
        assert_eq!(after_cleanup, before, "session endpoints changed during toggle acceptance or cleanup");
        assert_eq!(input_after_cleanup, Some(input_before), "input tick changed during toggle acceptance or cleanup");
        assert_eq!(fixture.state.toggle_calls.load(Ordering::Acquire), 0);
        assert_eq!(fixture.state.value_writes.load(Ordering::Acquire), 0);
    });
    eprintln!("Native toggle wait acceptance: {acceptance}; handlers and fixture closed; no dispatch or sampled session change observed.");
}

#[test]
fn native_value_property_boundary_records_empty_failed_and_null_samples() {
    // This checks the provider/client value boundary only. The full wait acceptance
    // below retains the independent quiet-session and no-input-change requirements.
    let mut fixture = Fixture::start();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _com = ComGuard::init_mta().unwrap();
        let automation = create_automation().unwrap();
        let element = unsafe { automation.ElementFromHandle(fixture.hwnd) }.unwrap();
        for (scenario, source, read_error, null_value) in [
            ("allocated_empty", "", false, false),
            ("allocated_nonempty", "boundary-sample", false, false),
            ("getter_e_fail", "", true, false),
            ("null_bstr", "", false, true),
        ] {
            *fixture.state.value.lock().unwrap() = source.into();
            fixture.state.value_read_error.store(read_error, Ordering::Release);
            fixture.state.value_null.store(null_value, Ordering::Release);
            let reads_before = fixture.state.value_reads.load(Ordering::Acquire);
            let result = unsafe { element.GetCurrentPropertyValueEx(UIA_ValueValuePropertyId, true) };
            let reads_after = fixture.state.value_reads.load(Ordering::Acquire);
            let metadata = match &result {
                Ok(value) => {
                    let (is_null, utf16_length) = if value.vt() == windows::Win32::System::Variant::VT_BSTR {
                        // Borrow the returned allocation. A clone would erase the
                        // distinction between an allocated empty BSTR and a null one.
                        let text = unsafe { &*value.Anonymous.Anonymous.Anonymous.bstrVal };
                        let raw = unsafe { std::ptr::read(text) }.into_raw();
                        (Some(raw.is_null()), Some(text.len()))
                    } else {
                        (None, None)
                    };
                    json!({"hresult":0, "vt":value.vt().0,
                        "bstrNull":is_null, "utf16Length":utf16_length})
                }
                Err(error) => json!({"hresult":error.code().0,
                    "vt":null, "bstrNull":null, "utf16Length":null}),
            };
            eprintln!("UIA value property boundary={}", json!({
                "scenario":scenario, "ignoreDefaultValue":true, "nativeResult":metadata,
                "providerReadsBefore":reads_before, "providerReadsAfter":reads_after,
                "valueWrites":fixture.state.value_writes.load(Ordering::Acquire),
                "strictSessionAcceptancePerformed":false, "sessionPreservationAsserted":false,
            }));
            assert!(reads_after > reads_before, "provider getter was not entered: {scenario}");
            if read_error {
                assert!(!result.as_ref().is_ok_and(|value| value.vt() == windows::Win32::System::Variant::VT_BSTR),
                    "failed provider read became a usable text sample: {metadata}");
            } else {
                let value = result.as_ref().unwrap();
                assert_eq!(value.vt(), windows::Win32::System::Variant::VT_BSTR, "{scenario}");
                assert_eq!(metadata["utf16Length"], json!(source.encode_utf16().count()), "{scenario}");
            }
            // UIA can normalize a provider's null BSTR into an allocated empty BSTR.
            // Only the received variant is observable; its source pointer is not.
            assert_eq!(fixture.state.value_writes.load(Ordering::Acquire), 0);
        }
    }));
    complete_acceptance_after_cleanup(outcome, || {
        let finished = fixture.try_finish();
        let window_exists = unsafe { IsWindow(Some(fixture.hwnd)) }.as_bool();
        eprintln!("UIA value property boundary cleanup={}", json!({
            "fixtureCleanupError":finished.as_ref().err(), "fixtureThreadJoined":fixture.worker.is_none(),
            "fixtureWindowExists":window_exists,
            "fixtureHwndCleared":fixture.state.hwnd.load(Ordering::Acquire) == 0,
            "strictSessionAcceptancePerformed":false, "sessionPreservationAsserted":false,
        }));
        assert!(finished.is_ok(), "{finished:?}");
        assert!(fixture.worker.is_none());
        assert_eq!(fixture.state.hwnd.load(Ordering::Acquire), 0);
        assert!(!window_exists);
        for counter in [&fixture.state.range_writes, &fixture.state.expansion_actions,
            &fixture.state.toggle_calls, &fixture.state.value_writes, &fixture.state.selection_actions] {
            assert_eq!(counter.load(Ordering::Acquire), 0);
        }
    });
}

#[test]
fn native_value_equals_wait_reads_exact_text_and_rechecks_without_dispatch() {
    let (before, input_before) = quiet_session_before_fixture();
    let mut fixture = Fixture::start();
    let hash = hash_handle_from_hwnd(fixture.hwnd);
    let runtime = Runtime::new(RuntimeEnv::new());
    let mut cleanup_sessions = Vec::new();
    let check_read_only = |payload: &Value| {
        for key in ["verified", "dispatched", "minimizedWakeAttempted", "captureAttempted",
            "captureProduced", "captureFrameReadbackCompleted", "captureOutputDelivered",
            "printWindowFallbackAttempted", "captureReliable"] {
            assert_eq!(payload[key], false, "{key}: {payload}");
        }
        assert_eq!(payload["captureRoute"], "none");
        assert_eq!(payload["visualChangeObserved"], Value::Null);
        assert_eq!(payload["foregroundPreserved"], true, "{payload}");
        assert_eq!(payload["cursorPreserved"], true, "{payload}");
    };
    let check_sample = |payload: &Value, matched: bool| {
        assert_eq!(payload["valueMatches"], matched, "{payload}");
        assert_eq!(payload["conditionVerified"], matched);
        assert_eq!(payload["matched"], matched);
        assert_eq!(payload["uiaStateIdentityMatched"], true);
        assert_eq!(payload["valueObservation"]["method"],
            "IUIAutomationElement.GetCurrentPropertyValueEx(Value.Value, true)");
        assert_eq!(payload["valueObservation"]["readAttempted"], true);
        assert_eq!(payload["valueObservation"]["readCompleted"], true);
        assert_eq!(payload["valueObservation"]["hresult"], Value::Null);
        assert!(!payload["valueObservation"]["rawState"].is_string(), "text sample leaked: {payload}");
        check_read_only(payload);
    };
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut args = json!({
            "condition":"uia_value_equals", "expectedValue":"value-poll-ready😀中", "windowHandleHash":hash,
            "query":{"nameExact":"uia-event-initial"}, "timeoutMs":3000, "intervalMs":50,
        });
        let mutation = fixture.change_value_after_next_read("value-poll-ready😀中", false);
        let polling = runtime.run_tool("observe.waitFor", &args);
        mutation.join().unwrap().unwrap();
        assert_eq!(polling["ok"], true, "{polling:?}");
        assert!(polling["data"]["attempts"].as_u64().unwrap() >= 2, "{polling:?}");
        for payload in [&polling["data"], &polling["evidence"]] {
            check_sample(payload, true);
            assert_eq!(payload["waitRoute"], "interval-polling");
        }
        assert!(!serde_json::to_string(&polling).unwrap().contains("value-poll-ready"));

        // Valid empty, whitespace and Unicode BSTR values are compared without trimming.
        for value in ["", "  ", "value-exact-A😀中 "] {
            *fixture.state.value.lock().unwrap() = value.into();
            args["expectedValue"] = json!(value);
            let exact = runtime.run_tool("observe.waitFor", &args);
            assert_eq!(exact["ok"], true, "{exact:?}");
            check_sample(&exact["data"], true);
        }
        for expected in ["value-exact-a😀中 ", "value-exact-A😀中"] {
            args["expectedValue"] = json!(expected);
            args["timeoutMs"] = json!(200);
            let mismatch = runtime.run_tool("observe.waitFor", &args);
            assert_eq!(mismatch["error"]["code"], "timeout", "{mismatch:?}");
            check_sample(&mismatch["evidence"], false);
            assert!(!serde_json::to_string(&mismatch).unwrap().contains("value-exact-"));
        }

        let start = runtime.run_tool("observe.start", &json!({
            "includeUiaEvents":true, "includeWindowSummary":false, "windowHandleHash":hash, "ttlMs":20000,
        }));
        if let Some(id) = start["data"]["sessionId"].as_str() { cleanup_sessions.push(id.to_owned()); }
        assert_eq!(start["ok"], true, "{start:?}");
        let session_id = start["data"]["sessionId"].as_str().unwrap().to_owned();
        args.as_object_mut().unwrap().remove("windowHandleHash");
        args["sessionId"] = json!(session_id);
        args["timeoutMs"] = json!(3000);
        args["eventFallbackMs"] = json!(1000);
        args["expectedValue"] = json!("value-event-ready😀");
        let mutation = fixture.change_value_after_next_read("value-event-ready😀", true);
        let event = runtime.run_tool("observe.waitFor", &args);
        mutation.join().unwrap().unwrap();
        assert_eq!(event["ok"], true, "{event:?}");
        assert!(event["data"]["attempts"].as_u64().unwrap() >= 2, "{event:?}");
        assert!(event["data"]["nativeEventWakeups"].as_u64().unwrap() >= 1, "{event:?}");
        for payload in [&event["data"], &event["evidence"]] {
            check_sample(payload, true);
            assert_eq!(payload["waitRoute"], "uia-native-events-with-periodic-recheck");
            assert_eq!(payload["nativeEventsConsumed"], false);
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        let signal = loop {
            let page = runtime.run_tool("observe.events", &json!({
                "sessionId":session_id, "refresh":false, "limit":100,
            }));
            assert_eq!(page["ok"], true, "{page:?}");
            if let Some(signal) = page["data"]["events"].as_array().unwrap().iter()
                .find(|event| event["property"] == "value") { break signal.clone(); }
            assert!(Instant::now() < deadline, "value signal lost or consumed: {page:?}");
            thread::sleep(Duration::from_millis(10));
        };
        args["expectedValue"] = json!("value-periodic-ready中");
        args["eventFallbackMs"] = json!(150);
        let mutation = fixture.change_value_after_next_read("value-periodic-ready中", false);
        let periodic = runtime.run_tool("observe.waitFor", &args);
        mutation.join().unwrap().unwrap();
        assert_eq!(periodic["ok"], true, "{periodic:?}");
        assert!(periodic["data"]["attempts"].as_u64().unwrap() >= 2);
        assert!(periodic["data"]["periodicRechecks"].as_u64().unwrap() >= 1, "{periodic:?}");
        check_sample(&periodic["data"], true);
        assert_eq!(periodic["data"]["nativeEventsConsumed"], false);

        // A synchronous matching value delivered after the overall deadline must fail.
        let hold_for = Duration::from_millis(1200);
        let release = fixture.delay_next_value_read(hold_for);
        args["timeoutMs"] = json!(800);
        let late = runtime.run_tool("observe.waitFor", &args);
        let held = release.join().unwrap().unwrap();
        assert!(held >= hold_for, "read gate released early: {held:?}");
        assert_eq!(late["error"]["code"], "timeout", "{late:?}");
        assert_eq!(late["evidence"]["conditionVerified"], false);
        assert_eq!(late["evidence"]["lastObservation"]["valueMatches"], true);
        assert!(late["evidence"]["lastObservation"]["valueObservation"]["elapsedMs"]
            .as_u64().unwrap() >= 1200, "{late:?}");
        check_read_only(&late["evidence"]);
        let retained = runtime.run_tool("observe.events", &json!({
            "sessionId":session_id, "cursor":0, "refresh":false, "limit":100,
        }));
        assert_eq!(retained["ok"], true, "{retained:?}");
        assert!(retained["data"]["events"].as_array().unwrap().contains(&signal), "{retained:?}");
        for receipt in [&event, &periodic, &late, &retained] {
            let rendered = serde_json::to_string(receipt).unwrap();
            assert!(!rendered.contains("value-event-ready"), "{receipt:?}");
            assert!(!rendered.contains("value-periodic-ready"), "{receipt:?}");
        }

        args["timeoutMs"] = json!(3000);
        args["expectedValue"] = json!("");
        fixture.state.value_read_error.store(true, Ordering::Release);
        let failed = runtime.run_tool("observe.waitFor", &args);
        assert_eq!(failed.get("error").and_then(|error| error.get("code")).and_then(Value::as_str),
            Some("provider_unavailable"), "{failed:?}");
        assert_eq!(failed["evidence"]["attempts"], 1);
        assert_eq!(failed["evidence"]["conditionVerified"], false);
        assert_eq!(failed["evidence"]["valueMatches"], Value::Null);
        assert_eq!(failed["evidence"]["valueObservation"]["readAttempted"], true);
        assert_eq!(failed["evidence"]["valueObservation"]["readCompleted"], false);
        check_read_only(&failed["evidence"]);
        fixture.state.value_read_error.store(false, Ordering::Release);
        // Use a non-label selector so a protected label is not required to find the control.
        args["query"] = json!({"controlType":"Custom"});
        for (protection, code) in [(1, "unsupported_target"), (-1, "provider_unavailable")] {
            fixture.state.protection.store(protection, Ordering::Release);
            let reads = fixture.state.value_reads.load(Ordering::Acquire);
            let protected = runtime.run_tool("observe.waitFor", &args);
            assert_eq!(protected["error"]["code"], code, "{protected:?}");
            assert_eq!(protected["evidence"]["attempts"], 1);
            assert_eq!(protected["evidence"]["conditionVerified"], false);
            assert_eq!(protected["evidence"]["valueObservation"]["readAttempted"], false);
            assert_eq!(fixture.state.value_reads.load(Ordering::Acquire), reads);
            check_read_only(&protected["evidence"]);
        }
        fixture.state.protection.store(0, Ordering::Release);
        fixture.state.value_supported.store(false, Ordering::Release);
        let unsupported = runtime.run_tool("observe.waitFor", &args);
        assert_eq!(unsupported["error"]["code"], "provider_unavailable", "{unsupported:?}");
        assert_eq!(unsupported["evidence"]["attempts"], 1);
        assert_eq!(unsupported["evidence"]["valueObservation"]["readAttempted"], false);
        check_read_only(&unsupported["evidence"]);
        json!({"exactCases":3, "nonmatches":2, "eventWakeups":event["data"]["nativeEventWakeups"],
            "periodicRechecks":periodic["data"]["periodicRechecks"], "lateReadMs":held.as_millis() as u64,
            "getterFailureStopped":true, "protectedStopped":true, "unsupportedStopped":true})
    }));
    let acceptance = complete_acceptance_after_cleanup(outcome, || {
        let stops: Vec<_> = cleanup_sessions.iter().map(|id| runtime.run_tool("observe.stop", &json!({"sessionId":id}))).collect();
        let registry = super::registry_status();
        let finished = fixture.try_finish();
        let window_exists = unsafe { IsWindow(Some(fixture.hwnd)) }.as_bool();
        assert!(stops.iter().all(|stop| stop["ok"] == true), "{stops:?}");
        assert!(stops.iter().all(|stop| stop["data"]["nativeHandlerRemovalAcknowledged"] == true), "{stops:?}");
        if registry["workerState"] != "not_started" { assert_eq!(registry["retainedRegistrationTargets"], 0); }
        assert!(finished.is_ok(), "{finished:?}");
        assert!(fixture.worker.is_none());
        assert_eq!(fixture.state.hwnd.load(Ordering::Acquire), 0);
        assert!(!window_exists);
        for counter in [&fixture.state.range_writes, &fixture.state.expansion_actions,
            &fixture.state.toggle_calls, &fixture.state.value_writes, &fixture.state.selection_actions] {
            assert_eq!(counter.load(Ordering::Acquire), 0);
        }
        assert_eq!(SessionSnapshot::capture(), before);
        assert_eq!(last_input_tick(), Some(input_before));
    });
    eprintln!("Native value equals wait acceptance: {acceptance}; handlers and fixture closed; no action, capture, wake or sampled session change.");
}

#[test]
fn native_range_value_wait_reads_inclusive_bounds_and_rechecks_without_dispatch() {
    let (before, input_before) = quiet_session_before_fixture();
    let mut fixture = Fixture::start();
    let hash = hash_handle_from_hwnd(fixture.hwnd);
    let runtime = Runtime::new(RuntimeEnv::new());
    let mut cleanup_sessions = Vec::new();
    let check_read_only = |payload: &Value| {
        for key in ["verified", "dispatched", "minimizedWakeAttempted", "captureAttempted",
            "captureProduced", "captureFrameReadbackCompleted", "captureOutputDelivered",
            "printWindowFallbackAttempted", "captureReliable"] {
            assert_eq!(payload[key], false, "{key}: {payload}");
        }
        assert_eq!(payload["captureRoute"], "none");
        assert_eq!(payload["visualChangeObserved"], Value::Null);
        assert_eq!(payload["foregroundPreserved"], true);
        assert_eq!(payload["cursorPreserved"], true);
    };
    let check_sample = |payload: &Value, value: f64, matched: bool| {
        assert_eq!(payload["rangeValue"], json!(value), "{payload}");
        assert_eq!(payload["conditionVerified"], matched);
        assert_eq!(payload["matched"], matched);
        assert_eq!(payload["uiaStateIdentityMatched"], true);
        assert_eq!(payload["rangeValueObservation"]["method"],
            "IUIAutomationElement.GetCurrentPropertyValueEx(RangeValue.Value, true)");
        assert_eq!(payload["rangeValueObservation"]["readAttempted"], true);
        assert_eq!(payload["rangeValueObservation"]["readCompleted"], true);
        assert_eq!(payload["rangeValueObservation"]["rawState"], json!(value));
        assert_eq!(payload["rangeValueObservation"]["hresult"], Value::Null);
        check_read_only(payload);
    };
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        for bounds in [json!({"minimumRangeValue":25.0}), json!({"maximumRangeValue":25.0}),
                       json!({"minimumRangeValue":25.0, "maximumRangeValue":25.0})] {
            let mut args = json!({
                "condition":"uia_range_value", "windowHandleHash":hash,
                "query":{"nameExact":"uia-event-initial"}, "timeoutMs":3000, "intervalMs":50,
            });
            args.as_object_mut().unwrap().extend(bounds.as_object().unwrap().clone());
            let reads = fixture.state.range_reads.load(Ordering::Acquire);
            let matched = runtime.run_tool("observe.waitFor", &args);
            assert_eq!(matched["ok"], true, "{matched:?}");
            assert!(fixture.state.range_reads.load(Ordering::Acquire) > reads);
            for payload in [&matched["data"], &matched["evidence"]] {
                check_sample(payload, 25.0, true);
                assert_eq!(payload["waitRoute"], "interval-polling");
                for (key, value) in bounds.as_object().unwrap() { assert_eq!(&payload[key], value); }
            }
        }
        let mismatch = runtime.run_tool("observe.waitFor", &json!({
            "condition":"uia_range_value", "minimumRangeValue":25.5, "windowHandleHash":hash,
            "query":{"nameExact":"uia-event-initial"}, "timeoutMs":250, "intervalMs":50,
        }));
        assert_eq!(mismatch["error"]["code"], "timeout", "{mismatch:?}");
        check_sample(&mismatch["evidence"], 25.0, false);
        assert_eq!(mismatch["evidence"]["lastObservation"]["observationCompleted"], true);

        let start = runtime.run_tool("observe.start", &json!({
            "includeUiaEvents":true, "includeWindowSummary":false, "windowHandleHash":hash, "ttlMs":20000,
        }));
        if let Some(id) = start["data"]["sessionId"].as_str() { cleanup_sessions.push(id.to_owned()); }
        assert_eq!(start["ok"], true, "{start:?}");
        let session_id = start["data"]["sessionId"].as_str().unwrap().to_owned();
        let state = Arc::clone(&fixture.state);
        let reads = state.range_reads.load(Ordering::Acquire);
        let mutation = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(2);
            while state.range_reads.load(Ordering::Acquire) == reads {
                if Instant::now() >= deadline { return false; }
                thread::sleep(Duration::from_millis(2));
            }
            *state.range_value.lock().unwrap() = 90.0;
            true
        });
        // No property event is raised: the native session must independently re-read the value.
        let args = json!({
            "condition":"uia_range_value", "minimumRangeValue":90.0, "maximumRangeValue":100.0,
            "sessionId":session_id, "query":{"nameExact":"uia-event-initial"},
            "timeoutMs":3000, "intervalMs":50, "eventFallbackMs":150,
        });
        let periodic = runtime.run_tool("observe.waitFor", &args);
        let mutated = mutation.join().unwrap();
        assert!(mutated, "UIA waiter did not perform the initial RangeValue read");
        assert_eq!(periodic["ok"], true, "{periodic:?}");
        assert!(periodic["data"]["attempts"].as_u64().unwrap() >= 2);
        assert!(periodic["data"]["periodicRechecks"].as_u64().unwrap() >= 1, "{periodic:?}");
        for payload in [&periodic["data"], &periodic["evidence"]] {
            check_sample(payload, 90.0, true);
            assert_eq!(payload["waitRoute"], "uia-native-events-with-periodic-recheck");
            assert_eq!(payload["nativeEventsConsumed"], false);
        }

        fixture.state.range_read_error.store(true, Ordering::Release);
        let failed = runtime.run_tool("observe.waitFor", &args);
        assert_eq!(failed["error"]["code"], "provider_unavailable", "{failed:?}");
        let evidence = &failed["evidence"];
        assert_eq!(evidence["attempts"], 1);
        assert_eq!(evidence["conditionVerified"], false);
        assert_eq!(evidence["rangeValue"], Value::Null);
        assert_eq!(evidence["rangeValueObservation"]["readAttempted"], true);
        assert_eq!(evidence["rangeValueObservation"]["readCompleted"], false);
        // UIA may replace the provider HRESULT with its reserved unsupported value.
        assert!(evidence["rangeValueObservation"]["error"].as_str().is_some_and(|error| !error.is_empty()));
        check_read_only(evidence);

        fixture.state.range_read_error.store(false, Ordering::Release);
        fixture.state.range_supported.store(false, Ordering::Release);
        let unsupported = runtime.run_tool("observe.waitFor", &args);
        assert_eq!(unsupported["error"]["code"], "provider_unavailable", "{unsupported:?}");
        assert_eq!(unsupported["evidence"]["attempts"], 1);
        assert_eq!(unsupported["evidence"]["conditionVerified"], false);
        assert_eq!(unsupported["evidence"]["rangeValue"], Value::Null);
        assert_eq!(unsupported["evidence"]["rangeValueObservation"]["readAttempted"], false);
        check_read_only(&unsupported["evidence"]);
        json!({"inclusiveBounds":3, "nonmatchTimedOut":true,
            "periodicRechecks":periodic["data"]["periodicRechecks"],
            "readFailureStopped":true, "unsupportedStopped":true})
    }));
    let acceptance = complete_acceptance_after_cleanup(outcome, || {
        let stops: Vec<_> = cleanup_sessions.iter().map(|id| runtime.run_tool("observe.stop", &json!({"sessionId":id}))).collect();
        let registry = super::registry_status();
        let finished = fixture.try_finish();
        let window_exists = unsafe { IsWindow(Some(fixture.hwnd)) }.as_bool();
        assert!(stops.iter().all(|stop| stop["ok"] == true), "{stops:?}");
        assert!(stops.iter().all(|stop| stop["data"]["nativeHandlerRemovalAcknowledged"] == true), "{stops:?}");
        if registry["workerState"] != "not_started" { assert_eq!(registry["retainedRegistrationTargets"], 0); }
        assert!(finished.is_ok(), "{finished:?}");
        assert!(fixture.worker.is_none());
        assert_eq!(fixture.state.hwnd.load(Ordering::Acquire), 0);
        assert!(!window_exists);
        for counter in [&fixture.state.range_writes, &fixture.state.expansion_actions,
            &fixture.state.toggle_calls, &fixture.state.value_writes, &fixture.state.selection_actions] {
            assert_eq!(counter.load(Ordering::Acquire), 0);
        }
        assert_eq!(SessionSnapshot::capture(), before);
        assert_eq!(last_input_tick(), Some(input_before));
    });
    eprintln!("Native range wait acceptance: {acceptance}; handlers and fixture closed; no action, capture, wake or sampled session change.");
}

#[test]
fn native_expansion_wait_reads_four_states_and_rechecks_signals_without_dispatch() {
    let (before, input_before) = quiet_session_before_fixture();
    let mut fixture = Fixture::start();
    let hash = hash_handle_from_hwnd(fixture.hwnd);
    let runtime = Arc::new(Runtime::new(RuntimeEnv::new()));
    let mut cleanup_sessions = Vec::new();
    let check_read_only = |payload: &Value| {
        for key in ["verified", "dispatched", "minimizedWakeAttempted", "captureAttempted",
            "captureProduced", "captureFrameReadbackCompleted", "captureOutputDelivered",
            "printWindowFallbackAttempted", "captureReliable"] {
            assert_eq!(payload[key], false, "{key}: {payload}");
        }
        assert_eq!(payload["captureRoute"], "none", "{payload}");
        assert_eq!(payload["visualChangeObserved"], Value::Null);
        assert_eq!(payload["foregroundPreserved"], true);
        assert_eq!(payload["cursorPreserved"], true);
    };
    let check_wait = |payload: &Value, expected: &str, observed: &str, matched: bool, route: &str| {
        assert_eq!(payload["expectedExpansionState"], expected, "{payload}");
        assert_eq!(payload["expansionState"], observed, "{payload}");
        assert_eq!(payload["conditionVerified"], matched, "{payload}");
        assert_eq!(payload["matched"], matched);
        assert_eq!(payload["uiaStateIdentityMatched"], true);
        assert_eq!(payload["expansionStateObservation"]["method"],
            "IUIAutomationElement.GetCurrentPropertyValueEx(ExpandCollapse.ExpandCollapseState, true)");
        assert_eq!(payload["expansionStateObservation"]["readAttempted"], true);
        assert_eq!(payload["expansionStateObservation"]["readCompleted"], true);
        assert_eq!(payload["expansionStateObservation"]["hresult"], Value::Null);
        assert_eq!(payload["waitRoute"], route);
        if route == "uia-native-events-with-periodic-recheck" {
            assert_eq!(payload["nativeEventsConsumed"], false);
            assert_eq!(payload["windowMinimizedBefore"], false);
            assert_eq!(payload["windowMinimizedAfter"], false);
        }
        check_read_only(payload);
    };
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        for (state, expected) in [
            (ExpandCollapseState_Collapsed, "collapsed"), (ExpandCollapseState_Expanded, "expanded"),
            (ExpandCollapseState_PartiallyExpanded, "partiallyExpanded"), (ExpandCollapseState_LeafNode, "leafNode"),
        ] {
            fixture.state.expansion_state.store(state.0, Ordering::Release);
            let reads = fixture.state.expansion_reads.load(Ordering::Acquire);
            let result = runtime.run_tool("observe.waitFor", &json!({
                "condition":"uia_expansion_state", "expectedExpansionState":expected, "windowHandleHash":hash,
                "query":{"nameExact":"uia-event-initial"}, "timeoutMs":3000, "intervalMs":50,
            }));
            assert_eq!(result["ok"], true, "{result:?}");
            assert!(fixture.state.expansion_reads.load(Ordering::Acquire) > reads);
            for payload in [&result["data"], &result["evidence"]] {
                check_wait(payload, expected, expected, true, "interval-polling");
                assert_eq!(payload["expansionStateObservation"]["rawState"], state.0);
            }
        }
        fixture.state.expansion_state.store(ExpandCollapseState_Collapsed.0, Ordering::Release);
        let start = runtime.run_tool("observe.start", &json!({
            "includeUiaEvents":true, "includeWindowSummary":false, "windowHandleHash":hash, "ttlMs":20000,
        }));
        if let Some(id) = start["data"]["sessionId"].as_str() { cleanup_sessions.push(id.to_string()); }
        assert_eq!(start["ok"], true, "{start:?}");
        assert_eq!(start["data"]["nativeUiaEvents"]["registrationAcknowledgements"], 2);
        let session_id = start["data"]["sessionId"].as_str().unwrap().to_owned();
        let mut args = json!({
            "condition":"uia_expansion_state", "expectedExpansionState":"expanded", "sessionId":session_id,
            "query":{"nameExact":"uia-event-initial"}, "timeoutMs":3000, "intervalMs":50, "eventFallbackMs":1000,
        });
        // The fixture has copied a collapsed state before the helper changes state and raises a signal.
        let mutation = fixture.change_expansion_after_next_read(ExpandCollapseState_Expanded, true);
        let matched = runtime.run_tool("observe.waitFor", &args);
        mutation.join().unwrap().unwrap();
        assert_eq!(matched["ok"], true, "{matched:?}");
        assert!(matched["data"]["attempts"].as_u64().unwrap() >= 2, "{matched:?}");
        assert!(matched["data"]["nativeEventWakeups"].as_u64().unwrap() >= 1, "{matched:?}");
        for payload in [&matched["data"], &matched["evidence"]] {
            check_wait(payload, "expanded", "expanded", true, "uia-native-events-with-periodic-recheck");
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        let signal = loop {
            let page = runtime.run_tool("observe.events", &json!({"sessionId":session_id,"refresh":false,"limit":100}));
            assert_eq!(page["ok"], true, "{page:?}");
            if let Some(signal) = page["data"]["events"].as_array().unwrap().iter()
                .find(|event| event["property"] == "expansionState") {
                break signal.clone();
            }
            assert!(Instant::now() < deadline, "expansion signal lost or consumed: {page:?}");
            thread::sleep(Duration::from_millis(10));
        };
        assert!(signal["seq"].is_u64());
        assert_eq!(signal["eventSource"], "uia-native");
        assert_eq!(signal["verified"], false);
        assert!(signal.get("newValue").is_none());
        assert!(signal.get("sender").is_none());

        // No signal is raised; periodic independent reads must still discover the collapse.
        args["expectedExpansionState"] = json!("collapsed");
        args["eventFallbackMs"] = json!(150);
        let mutation = fixture.change_expansion_after_next_read(ExpandCollapseState_Collapsed, false);
        let periodic = runtime.run_tool("observe.waitFor", &args);
        mutation.join().unwrap().unwrap();
        assert_eq!(periodic["ok"], true, "{periodic:?}");
        assert!(periodic["data"]["periodicRechecks"].as_u64().unwrap() >= 1, "{periodic:?}");
        assert_eq!(periodic["data"]["nativeEventWakeups"], 0, "{periodic:?}");
        for payload in [&periodic["data"], &periodic["evidence"]] {
            check_wait(payload, "collapsed", "collapsed", true, "uia-native-events-with-periodic-recheck");
        }
        args["expectedExpansionState"] = json!("expanded");
        args["timeoutMs"] = json!(300);
        let mismatch = runtime.run_tool("observe.waitFor", &args);
        assert_eq!(mismatch["error"]["code"], "timeout", "{mismatch:?}");
        check_wait(&mismatch["evidence"], "expanded", "collapsed", false, "uia-native-events-with-periodic-recheck");
        assert_eq!(mismatch["evidence"]["lastObservation"]["observationCompleted"], true);

        args["timeoutMs"] = json!(3000);
        args["expectedExpansionState"] = json!("leafNode");
        for read_error in [true, false] {
            fixture.state.expansion_read_error.store(read_error, Ordering::Release);
            fixture.state.expansion_state.store(if read_error { ExpandCollapseState_Collapsed.0 } else { 99 }, Ordering::Release);
            let unavailable = runtime.run_tool("observe.waitFor", &args);
            assert_eq!(unavailable["error"]["code"], "provider_unavailable", "{unavailable:?}");
            let evidence = &unavailable["evidence"];
            assert_eq!(evidence["attempts"], 1, "{unavailable:?}");
            assert_eq!(evidence["conditionVerified"], false);
            assert_eq!(evidence["expansionState"], Value::Null);
            assert_eq!(evidence["expansionStateObservation"]["readAttempted"], true);
            assert!(evidence["expansionStateObservation"]["error"].as_str().is_some_and(|error| !error.is_empty()));
            if read_error {
                // UIA can expose a reserved unsupported value instead of the provider's HRESULT.
                assert_eq!(evidence["expansionStateObservation"]["readCompleted"], false);
            }
            check_read_only(evidence);
        }
        fixture.state.expansion_read_error.store(false, Ordering::Release);
        fixture.state.expansion_state.store(ExpandCollapseState_Expanded.0, Ordering::Release);
        args["expectedExpansionState"] = json!("expanded");
        let late_hold = Duration::from_millis(1200);
        let release = fixture.delay_next_expansion_read(late_hold);
        args["timeoutMs"] = json!(800);
        let late = runtime.run_tool("observe.waitFor", &args);
        let held = release.join().unwrap().unwrap();
        assert!(held >= late_hold, "expansion read gate released early: {held:?}");
        assert_eq!(late["error"]["code"], "timeout", "{late:?}");
        assert_eq!(late["evidence"]["attempts"], 1);
        check_wait(&late["evidence"], "expanded", "expanded", false, "uia-native-events-with-periodic-recheck");
        assert!(late["evidence"]["lastObservation"]["expansionStateObservation"]["elapsedMs"].as_u64().unwrap() >= 1200, "{late:?}");
        let retained = runtime.run_tool("observe.events", &json!({
            "sessionId":session_id, "cursor":0, "refresh":false, "limit":100,
        }));
        assert_eq!(retained["ok"], true, "{retained:?}");
        assert!(retained["data"]["events"].as_array().unwrap().contains(&signal), "waits altered the native signal: {retained:?}");

        // Reuse the shared session-cancellation path with a real expansion sample.
        args["expectedExpansionState"] = json!("collapsed");
        args["timeoutMs"] = json!(3000);
        let stop_runtime = Arc::clone(&runtime);
        let stop_id = session_id.clone();
        let stopping = fixture.after_next_expansion_read(move || {
            Ok(stop_runtime.run_tool("observe.stop", &json!({"sessionId":stop_id})))
        });
        let cancelled = runtime.run_tool("observe.waitFor", &args);
        let stopped = stopping.join().unwrap().unwrap();
        assert_eq!(stopped["ok"], true, "{stopped:?}");
        assert_eq!(stopped["data"]["nativeHandlerRemovalAcknowledged"], true);
        assert_eq!(cancelled["error"]["code"], "observation_cancelled", "{cancelled:?}");
        assert_eq!(cancelled["evidence"]["conditionVerified"], false);
        assert_eq!(cancelled["evidence"]["nativeEventsConsumed"], false);
        assert_eq!(cancelled["evidence"]["lastObservation"]["expansionState"], "expanded");
        check_read_only(&cancelled["evidence"]);

        let ttl = runtime.run_tool("observe.start", &json!({
            "includeUiaEvents":true, "includeWindowSummary":false, "windowHandleHash":hash, "ttlMs":1000,
        }));
        if let Some(id) = ttl["data"]["sessionId"].as_str() { cleanup_sessions.push(id.to_string()); }
        assert_eq!(ttl["ok"], true, "{ttl:?}");
        args["sessionId"] = ttl["data"]["sessionId"].clone();
        let expired = runtime.run_tool("observe.waitFor", &args);
        assert_eq!(expired["error"]["code"], "observation_cancelled", "{expired:?}");
        assert_eq!(expired["evidence"]["conditionVerified"], false);
        assert_eq!(expired["evidence"]["lastObservation"]["expansionState"], "expanded");
        check_read_only(&expired["evidence"]);
        json!({"eventWakeups":matched["data"]["nativeEventWakeups"], "periodicRechecks":periodic["data"]["periodicRechecks"],
            "lateReadMs":late["evidence"]["lastObservation"]["expansionStateObservation"]["elapsedMs"],
            "signalSeq":signal["seq"], "stopCancelled":true, "ttlCancelled":true})
    }));
    let acceptance = complete_acceptance_after_cleanup(outcome, || {
        let stops: Vec<_> = cleanup_sessions.iter().map(|id| runtime.run_tool("observe.stop", &json!({"sessionId":id}))).collect();
        let registry = super::registry_status();
        let finished = fixture.try_finish();
        let window_exists = unsafe { IsWindow(Some(fixture.hwnd)) }.as_bool();
        eprintln!("UIA expansion wait cleanup={}", json!({
            "stops":stops, "registry":registry, "fixtureCleanupError":finished.as_ref().err(),
            "fixtureThreadJoined":fixture.worker.is_none(), "fixtureWindowExists":window_exists,
            "fixtureHwndCleared":fixture.state.hwnd.load(Ordering::Acquire) == 0,
            "sessionBefore":format!("{before:?}"), "sessionAfter":format!("{:?}", SessionSnapshot::capture()),
            "inputBefore":input_before, "inputAfter":last_input_tick(),
        }));
        assert!(stops.iter().all(|stop| stop["ok"] == true), "{stops:?}");
        if registry["workerState"] != "not_started" {
            assert_eq!(registry["retainedRegistrationTargets"], 0);
        }
        assert!(finished.is_ok(), "{finished:?}");
        assert!(fixture.worker.is_none());
        assert_eq!(fixture.state.hwnd.load(Ordering::Acquire), 0);
        assert!(!window_exists);
        assert_eq!(fixture.state.expansion_actions.load(Ordering::Acquire), 0);
        assert_eq!(fixture.state.toggle_calls.load(Ordering::Acquire), 0);
        assert_eq!(fixture.state.value_writes.load(Ordering::Acquire), 0);
        assert_eq!(fixture.state.selection_actions.load(Ordering::Acquire), 0);
        assert_eq!(SessionSnapshot::capture(), before);
        assert_eq!(last_input_tick(), Some(input_before));
    });
    eprintln!("Native expansion wait acceptance: {acceptance}; native handlers and owned fixture closed; no action, capture, wake or sampled session change.");
}

#[test]
fn native_selected_wait_rechecks_state_and_rejects_unknown_without_dispatch() {
    let (before, input_before) = quiet_session_before_fixture();
    let mut fixture = Fixture::start();
    let runtime = Runtime::new(RuntimeEnv::new());
    let hash = hash_handle_from_hwnd(fixture.hwnd);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut args = json!({"condition":"uia_unselected", "windowHandleHash":hash,
            "query":{"nameExact":"uia-event-initial"}, "timeoutMs":3000, "intervalMs":50});
        fixture.state.selected.store(0, Ordering::Release);
        let unselected = runtime.run_tool("observe.waitFor", &args);
        assert_eq!(unselected["ok"], true, "{unselected:?}");
        assert_eq!(unselected["evidence"]["isSelected"], false);
        args["condition"] = json!("uia_selected");
        args["timeoutMs"] = json!(200);
        let mismatch = runtime.run_tool("observe.waitFor", &args);
        assert_eq!(mismatch["error"]["code"], "timeout", "{mismatch:?}");
        assert_eq!(mismatch["evidence"]["conditionVerified"], false);
        assert_eq!(mismatch["evidence"]["lastObservation"]["isSelected"], false);
        args["timeoutMs"] = json!(3000);
        let initial_reads = fixture.state.selected_reads.load(Ordering::Acquire);
        let state = Arc::clone(&fixture.state);
        let mutation = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(2);
            while state.selected_reads.load(Ordering::Acquire) == initial_reads {
                if Instant::now() >= deadline { return false; }
                thread::sleep(Duration::from_millis(2));
            }
            state.selected.store(1, Ordering::Release);
            true
        });
        let selected = runtime.run_tool("observe.waitFor", &args);
        let mutation_completed = mutation.join().unwrap();
        assert!(mutation_completed);
        assert_eq!(selected["ok"], true, "{selected:?}");
        assert!(selected["data"]["attempts"].as_u64().unwrap() >= 2);
        for payload in [&selected["data"], &selected["evidence"]] {
            assert_eq!(payload["isSelected"], true);
            assert_eq!(payload["selectedObservation"]["readCompleted"], true);
            assert_eq!(payload["selectedObservation"]["rawState"], true);
            assert_eq!(payload["uiaStateIdentityMatched"], true);
            assert_eq!(payload["conditionVerified"], true);
            for key in ["dispatched", "verified", "captureAttempted", "minimizedWakeAttempted"] {
                assert_eq!(payload[key], false, "{key}: {payload}");
            }
        }
        for unknown in [-1, 2] {
            fixture.state.selected.store(unknown, Ordering::Release);
            for condition in ["uia_selected", "uia_unselected"] {
                args["condition"] = json!(condition);
                let unavailable = runtime.run_tool("observe.waitFor", &args);
                assert_eq!(unavailable["error"]["code"], "provider_unavailable", "{unavailable:?}");
                assert_eq!(unavailable["evidence"]["attempts"], 1);
                assert_eq!(unavailable["evidence"]["conditionVerified"], false);
                assert!(unavailable["evidence"]["isSelected"].is_null());
            }
        }
    }));
    complete_acceptance_after_cleanup(outcome, || {
        fixture.finish();
        assert_eq!(fixture.state.toggle_calls.load(Ordering::Acquire), 0);
        assert_eq!(fixture.state.value_writes.load(Ordering::Acquire), 0);
        assert_eq!(fixture.state.value_reads.load(Ordering::Acquire), 0);
        assert_eq!(fixture.state.selection_actions.load(Ordering::Acquire), 0);
        assert_eq!(SessionSnapshot::capture(), before);
        assert_eq!(last_input_tick(), Some(input_before));
    });
}

#[test]
fn native_enabled_wait_polls_disabled_and_rereads_after_enabled_signal() {
    let (before, input_before) = quiet_session_before_fixture();
    let mut fixture = Fixture::start();
    fixture.state.enabled.store(false, Ordering::Release);
    let hash = hash_handle_from_hwnd(fixture.hwnd);
    let runtime = Runtime::new(RuntimeEnv::new());
    let check_read = |result: &JsonObject, enabled: bool| {
        assert_eq!(result["ok"], true, "{result:?}");
        assert_eq!(result["data"]["target"]["isEnabled"], enabled);
        for payload in [&result["data"], &result["evidence"]] {
            assert_eq!(payload["isEnabled"], enabled, "{payload}");
            assert_eq!(payload["enabledObservation"]["readCompleted"], true);
            assert_eq!(payload["conditionVerified"], true);
            for key in ["verified", "dispatched", "captureAttempted", "minimizedWakeAttempted"] {
                assert_eq!(payload[key], false, "{key}: {payload}");
            }
        }
    };
    let disabled = runtime.run_tool("observe.waitFor", &json!({
        "windowHandleHash":hash, "condition":"uia_disabled",
        "query":{"nameExact":"uia-event-initial"}, "timeoutMs":3000,
    }));
    check_read(&disabled, false);
    assert_eq!(disabled["data"]["waitRoute"], "interval-polling");

    let start = runtime.run_tool("observe.start", &json!({
        "windowHandleHash":hash, "includeUiaEvents":true, "includeWindowSummary":false, "ttlMs":10000,
    }));
    assert_eq!(start["ok"], true, "{start:?}");
    let session_id = start["data"]["sessionId"].as_str().unwrap();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // Gate on a copied nonmatching name, not the number of IsEnabled reads per lookup.
        // Only IsEnabled raises a signal. The next lookup must find the new name and read its state.
        let commands = fixture.commands.clone();
        let mutation = fixture.after_next_name_read(move || {
            let (reply, receive) = mpsc::channel();
            commands.send(FixtureCommand::EnableNamedControl("uia-event-ready".into(), reply))
                .map_err(|error| error.to_string())?;
            receive.recv_timeout(Duration::from_secs(2)).map_err(|error| error.to_string())?
        });
        let enabled = runtime.run_tool("observe.waitFor", &json!({
            "sessionId":session_id, "condition":"uia_enabled", "query":{"nameExact":"uia-event-ready"},
            "timeoutMs":3000, "intervalMs":50, "eventFallbackMs":3000,
        }));
        mutation.join().unwrap().unwrap();
        check_read(&enabled, true);
        let data = &enabled["data"];
        assert_eq!(data["target"]["name"], "uia-event-ready");
        assert_eq!(data["waitRoute"], "uia-native-events-with-periodic-recheck");
        assert!(data["attempts"].as_u64().unwrap() >= 2, "{data}");
        assert!(data["nativeEventWakeups"].as_u64().unwrap() >= 1, "{data}");
        assert_eq!(data["nativeEventsConsumed"], false);
        let page = runtime.run_tool("observe.events", &json!({"sessionId":session_id}));
        assert_eq!(page["ok"], true, "{page:?}");
        assert!(page["data"]["events"].as_array().unwrap().iter().any(|event| {
            event["property"] == "enabled" && event["verified"] == false
        }), "{page:?}");
    }));
    complete_acceptance_after_cleanup(outcome, || {
        let stop = runtime.run_tool("observe.stop", &json!({"sessionId":session_id}));
        fixture.finish();
        assert_eq!(stop["ok"], true, "{stop:?}");
        assert_eq!(stop["data"]["nativeHandlerRemovalAcknowledged"], true);
        assert_eq!(fixture.state.toggle_calls.load(Ordering::Acquire), 0);
        assert_eq!(fixture.state.value_writes.load(Ordering::Acquire), 0);
        assert_eq!(SessionSnapshot::capture(), before);
        assert_eq!(last_input_tick(), Some(input_before));
    });
}

#[test]
fn native_step_verifies_uia_state_and_replays_without_rereading() {
    let (before, input_before) = quiet_session_before_fixture();
    let mut fixture = Fixture::start();
    let hash = hash_handle_from_hwnd(fixture.hwnd);
    let runtime = Runtime::new(RuntimeEnv::new());
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let reads = || (
            fixture.state.name_reads.load(Ordering::Acquire),
            fixture.state.toggle_reads.load(Ordering::Acquire),
            fixture.state.offscreen_reads.load(Ordering::Acquire),
            fixture.state.selected_reads.load(Ordering::Acquire),
            fixture.state.expansion_reads.load(Ordering::Acquire),
            fixture.state.value_reads.load(Ordering::Acquire),
        );
        for condition in [
            "uia_enabled", "uia_disabled", "uia_onscreen", "uia_offscreen", "uia_selected", "uia_unselected", "uia_toggle_state", "uia_expansion_state", "uia_value_equals", "uia_present", "uia_absent",
        ] {
            let enabled = condition != "uia_disabled";
            fixture.state.enabled.store(enabled, Ordering::Release);
            let offscreen = condition == "uia_offscreen";
            fixture.state.offscreen.store(offscreen, Ordering::Release);
            let offscreen_reads = fixture.state.offscreen_reads.load(Ordering::Acquire);
            let selected = condition == "uia_selected";
            fixture.state.selected.store(i32::from(selected), Ordering::Release);
            let mut expected = json!({
                "condition":condition, "timeoutMs":3000,
                "query":{"windowHandleHash":hash, "nameExact":"uia-event-initial"},
            });
            if condition == "uia_toggle_state" {
                expected["expectedToggleState"] = json!("off");
            }
            if condition == "uia_expansion_state" {
                fixture.state.expansion_state.store(ExpandCollapseState_Collapsed.0, Ordering::Release);
                expected["expectedExpansionState"] = json!("collapsed");
            }
            if condition == "uia_value_equals" {
                *fixture.state.value.lock().unwrap() = "value-automation-observed😀".into();
                expected["expectedValue"] = json!("value-automation-observed😀");
            }
            let mut args = json!({
                "resolve":{"kind":"point", "bounds":{"left":5,"top":5,"width":10,"height":10}},
                "action":{"type":"preview"}, "verify":{"expected":expected}, "idempotencyKey":condition,
            });
            let result = runtime.run_tool("automation.step", &args);
            assert_eq!(result["ok"], true, "{result:?}");
            assert_eq!(result["data"]["condition"], condition);
            assert_eq!(result["data"]["conditionVerified"], true);
            let evidence = &result["evidence"];
            assert_eq!(evidence["verified"], false);
            assert_eq!(evidence["actionResult"]["evidence"]["dispatched"], false);
            let observed = &evidence["conditionResult"]["evidence"];
            assert_eq!(observed["conditionVerified"], true);
            for key in ["dispatched", "captureAttempted", "minimizedWakeAttempted"] {
                assert_eq!(observed[key], false, "{key}: {observed}");
            }
            // Invert mutable states before replay. No new lookup or pattern read is allowed.
            if condition == "uia_toggle_state" {
                assert_eq!(observed["toggleState"], "off");
                assert_eq!(observed["toggleStateObservation"]["readCompleted"], true);
                fixture.change_toggle(ToggleState_On, false);
            } else if condition == "uia_expansion_state" {
                assert_eq!(observed["expansionState"], "collapsed");
                assert_eq!(observed["expansionStateObservation"]["readCompleted"], true);
                fixture.state.expansion_state.store(ExpandCollapseState_Expanded.0, Ordering::Release);
            } else if condition == "uia_value_equals" {
                assert_eq!(observed["valueMatches"], true);
                assert_eq!(observed["valueObservation"]["readCompleted"], true);
                assert_eq!(observed["valueObservation"]["rawState"], Value::Null);
                assert!(!serde_json::to_string(&result).unwrap().contains("value-automation-observed"));
                *fixture.state.value.lock().unwrap() = "value-automation-changed".into();
            } else if matches!(condition, "uia_onscreen" | "uia_offscreen") {
                // Check the provider's flag, independent of actual screen coverage.
                assert!(fixture.state.offscreen_reads.load(Ordering::Acquire) > offscreen_reads);
                assert_eq!(observed["isOffscreen"], offscreen);
                assert_eq!(observed["offscreenObservation"]["readCompleted"], true);
                assert_eq!(observed["offscreenObservation"]["rawState"], offscreen);
                assert_eq!(observed["uiaStateIdentityMatched"], true);
                assert_eq!(evidence["conditionResult"]["data"]["target"]["isOffscreen"], offscreen);
                fixture.state.offscreen.store(!offscreen, Ordering::Release);
            } else if matches!(condition, "uia_selected" | "uia_unselected") {
                assert_eq!(observed["isSelected"], selected);
                assert_eq!(observed["selectedObservation"]["readCompleted"], true);
                assert_eq!(observed["selectedObservation"]["rawState"], selected);
                assert_eq!(observed["uiaStateIdentityMatched"], true);
                fixture.state.selected.store(i32::from(!selected), Ordering::Release);
            } else if matches!(condition, "uia_present" | "uia_absent") {
                assert_eq!(observed["uiaStateIdentityPhase"], "after_read");
                assert_eq!(observed["uiaStateIdentityMatched"], true);
                let action_id = &result["data"]["targetId"];
                assert!(action_id.is_string());
                assert_eq!(action_id, &evidence["resolveResult"]["data"]["targetId"]);
                let wait = &evidence["conditionResult"]["data"];
                if condition == "uia_present" {
                    assert!(wait["targetId"].is_string());
                    assert_ne!(&wait["targetId"], action_id);
                    // The next iteration must observe that this exact name is now absent.
                    fixture.change_name("uia-event-renamed");
                } else {
                    assert!(wait.get("targetId").is_none());
                    assert_eq!(wait["lastObservation"]["observationStatus"], "not_found");
                    assert_eq!(wait["lastObservation"]["observationCompleted"], true);
                    fixture.change_name("uia-event-initial");
                }
            } else {
                assert_eq!(observed["isEnabled"], enabled);
                assert_eq!(observed["enabledObservation"]["readCompleted"], true);
                fixture.state.enabled.store(!enabled, Ordering::Release);
            }
            let prior_reads = reads();
            args["replayOnly"] = json!(true);
            let replay = runtime.run_tool("automation.step", &args);
            assert_eq!(replay["ok"], true, "{replay:?}");
            assert_eq!(replay["data"]["replayed"], true);
            assert_eq!(replay["data"]["condition"], condition);
            assert_eq!(replay["data"]["conditionVerified"], true);
            assert_eq!(replay["evidence"]["stepsRun"], 0);
            assert_eq!(reads(), prior_reads, "{condition}");
            if condition == "uia_value_equals" {
                assert!(!serde_json::to_string(&replay).unwrap().contains("value-automation-observed"));
            }
        }
    }));
    complete_acceptance_after_cleanup(outcome, || {
        fixture.finish();
        assert_eq!(fixture.state.toggle_calls.load(Ordering::Acquire), 0);
        assert_eq!(fixture.state.value_writes.load(Ordering::Acquire), 0);
        assert_eq!(fixture.state.expansion_actions.load(Ordering::Acquire), 0);
        assert_eq!(SessionSnapshot::capture(), before);
        assert_eq!(last_input_tick(), Some(input_before));
    });
}

fn check_workflow_wait_binding(hash: &str, fixture: &Fixture) {
    let dir = std::env::temp_dir().join(format!("wcm-workflow-window-{}", crate::trace_id()));
    std::fs::create_dir(&dir).unwrap();
    let mut env = RuntimeEnv::new();
    env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into());
    env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.display().to_string());
    let runtime = Runtime::new(env);
    // Only window.list receives the hash. The wait has neither a session nor its own window selector.
    let mut direct = json!({"idempotencyKey":"list-then-wait", "dryRun":true, "steps":[
        {"tool":"window.list","arguments":{"windowHandleHash":hash}},
        {"tool":"observe.waitFor","windowFromStep":0,"arguments":{
            "condition":"uia_present","query":{"nameExact":"uia-event-initial"},"timeoutMs":3000}}
    ]});
    let reads = || fixture.state.name_reads.load(Ordering::Acquire);
    let planned = runtime.run_tool("workflow.run", &direct);
    direct["dryRun"] = json!(false);
    let before_wait = reads();
    let waited = runtime.run_tool("workflow.run", &direct);
    let after_wait = reads();
    direct["replayOnly"] = json!(true);
    let historical = runtime.run_tool("workflow.run", &direct);
    let after_replay = reads();
    // Later workflows resolve the same control and may replace this cache entry.
    let cached = runtime.run_tool("target.preview", &json!({"targetId":waited["data"]["targetIds"]["1"]}));

    // Neither workflow receives the fixture's hash. Confirm the binding on the cached
    // target and on a separate native subscription.
    let pid = std::process::id();
    let source = json!({"tool":"observe.waitFor","arguments":{"condition":"window_present","timeoutMs":3000,
        "query":{"processId":pid,"className":format!("WcmNativeUiaEvents_{pid}")}}});
    let before_resolve = reads();
    let resolved = runtime.run_tool("workflow.run", &json!({"steps":[source,
        {"tool":"target.resolve","windowFromStep":0,"arguments":{
            "kind":"uia","query":{"nameExact":"uia-event-initial"},"timeoutMs":3000}}
    ]}));
    let after_resolve = reads();
    let resolved_preview = runtime.run_tool("target.preview", &json!({"targetId":resolved["data"]["targetIds"]["1"]}));
    let mut plan = json!({"idempotencyKey":"wait-for-fixture", "steps":[
        source,
        {"tool":"observe.start","windowFromStep":0,"arguments":{
            "includeWindowSummary":false,"includeUiaEvents":true,"ttlMs":10000}},
        {"tool":"observe.waitFor","sessionFromStep":1,"arguments":{
            "condition":"uia_present","query":{"nameExact":"uia-event-initial"},"timeoutMs":3000}},
        {"tool":"observe.stop","sessionFromStep":1,"alwaysRun":true}
    ]});
    let result = runtime.run_tool("workflow.run", &plan);
    if result["ok"] != true && let Some(id) = result["evidence"]["observationSessionIds"]["1"].as_str() {
        runtime.run_tool("observe.stop", &json!({"sessionId":id}));
    }
    plan["replayOnly"] = json!(true);
    let replay = runtime.run_tool("workflow.run", &plan);
    let original_value = std::mem::replace(&mut *fixture.state.value.lock().unwrap(), "workflow-read-value😀".into());
    let mut bound = json!({"idempotencyKey":"resolve-then-read", "dryRun":true, "steps":[
        {"tool":"window.list","arguments":{"windowHandleHash":hash}},
        {"tool":"target.resolve","windowFromStep":0,"arguments":{
            "kind":"uia","query":{"nameExact":"uia-event-initial"},"timeoutMs":3000}},
        {"tool":"target.read","targetFromStep":1,"arguments":{"includeValue":true,"timeoutMs":3000}},
        {"tool":"target.preview","targetFromStep":1}
    ]});
    let value_reads_before = fixture.state.value_reads.load(Ordering::Acquire);
    let bound_preview = runtime.run_tool("workflow.run", &bound);
    let value_reads_after_preview = fixture.state.value_reads.load(Ordering::Acquire);
    bound["dryRun"] = json!(false);
    let bound_result = runtime.run_tool("workflow.run", &bound);
    let value_reads_after = fixture.state.value_reads.load(Ordering::Acquire);
    bound["replayOnly"] = json!(true);
    let bound_replay = runtime.run_tool("workflow.run", &bound);
    let value_reads_after_replay = fixture.state.value_reads.load(Ordering::Acquire);
    *fixture.state.value.lock().unwrap() = original_value;
    let original_value = std::mem::replace(&mut *fixture.state.value.lock().unwrap(), "value-workflow-observed😀".into());
    let mut value_direct = json!({"idempotencyKey":"list-then-value-wait", "dryRun":true, "steps":[
        {"tool":"window.list","arguments":{"windowHandleHash":hash}},
        {"tool":"observe.waitFor","windowFromStep":0,"arguments":{
            "condition":"uia_value_equals","expectedValue":"value-workflow-observed😀",
            "query":{"nameExact":"uia-event-initial"},"timeoutMs":3000}}
    ]});
    let value_wait_reads_before = fixture.state.value_reads.load(Ordering::Acquire);
    let value_direct_preview = runtime.run_tool("workflow.run", &value_direct);
    let value_wait_reads_after_preview = fixture.state.value_reads.load(Ordering::Acquire);
    value_direct["dryRun"] = json!(false);
    let value_direct_result = runtime.run_tool("workflow.run", &value_direct);
    let value_wait_reads_after = fixture.state.value_reads.load(Ordering::Acquire);
    *fixture.state.value.lock().unwrap() = "value-workflow-changed".into();
    value_direct["replayOnly"] = json!(true);
    let value_direct_replay = runtime.run_tool("workflow.run", &value_direct);
    let value_wait_reads_after_replay = fixture.state.value_reads.load(Ordering::Acquire);
    *fixture.state.value.lock().unwrap() = "value-workflow-observed😀".into();
    let value_session = runtime.run_tool("workflow.run", &json!({"idempotencyKey":"session-then-value-wait", "steps":[
        source,
        {"tool":"observe.start","windowFromStep":0,"arguments":{
            "includeWindowSummary":false,"includeUiaEvents":true,"ttlMs":10000}},
        {"tool":"observe.waitFor","sessionFromStep":1,"arguments":{
            "condition":"uia_value_equals","expectedValue":"value-workflow-observed😀",
            "query":{"nameExact":"uia-event-initial"},"timeoutMs":3000}},
        {"tool":"observe.stop","sessionFromStep":1,"alwaysRun":true}
    ]}));
    if value_session["ok"] != true && let Some(id) = value_session["evidence"]["observationSessionIds"]["1"].as_str() {
        runtime.run_tool("observe.stop", &json!({"sessionId":id}));
    }
    *fixture.state.value.lock().unwrap() = original_value;
    let audit = crate::audit::audit_log_path(runtime.env());
    let log = std::fs::read_to_string(&audit);
    if audit.exists() {
        std::fs::remove_file(audit).unwrap();
    }
    std::fs::remove_dir(&dir).unwrap();
    assert_eq!(bound_preview["data"]["targetBindings"], json!({"2":1,"3":1}));
    assert_eq!(value_reads_after_preview, value_reads_before);
    assert_eq!(bound_result["ok"], true, "{bound_result:?}");
    let bound_receipts = &bound_result["evidence"]["stepReceipts"];
    assert_eq!(bound_receipts["1"]["targetBindingSatisfied"], true);
    assert_eq!(bound_receipts["2"]["targetFromStep"], 1);
    assert_eq!(bound_receipts["2"]["result"]["evidence"]["valueObservation"], "observed");
    assert_eq!(bound_receipts["2"]["result"]["evidence"]["targetId"], bound_result["data"]["targetIds"]["1"]);
    assert!(value_reads_after > value_reads_before);
    assert_eq!(bound_result["data"]["targetReads"]["2"]["values"], json!([{"text":"workflow-read-value😀"}]));
    for level in ["summary", "standard", "debug"] {
        let view = crate::result::apply_evidence_level(bound_result.clone(), Some(level), None);
        for section in ["summary", "evidence"] {
            assert!(!serde_json::to_string(&view[section]).unwrap().contains("workflow-read-value"));
        }
        if level == "summary" {
            assert!(view.get("data").is_none());
        } else {
            assert_eq!(view["data"]["targetReads"]["2"]["values"], json!([{"text":"workflow-read-value😀"}]));
        }
    }
    assert_eq!(bound_replay["ok"], true, "{bound_replay:?}");
    assert_eq!(bound_replay["evidence"]["stepsRun"], 0);
    assert_eq!(value_reads_after_replay, value_reads_after);
    assert!(bound_replay["data"].get("targetReads").is_none());
    assert_eq!(bound_replay["data"]["targetReadSummaries"]["2"]["readContentOmitted"], true);
    assert!(!serde_json::to_string(&bound_replay).unwrap().contains("workflow-read-value"));
    assert!(!log.as_ref().unwrap().contains("workflow-read-value"));
    assert_eq!(value_direct_preview["ok"], true, "{value_direct_preview:?}");
    assert_eq!(value_wait_reads_after_preview, value_wait_reads_before);
    assert_eq!(value_direct_result["ok"], true, "{value_direct_result:?}");
    let value_receipt = &value_direct_result["evidence"]["stepReceipts"]["1"];
    assert_eq!(value_receipt["windowFromStep"], 0);
    assert_eq!(value_receipt["result"]["evidence"]["conditionVerified"], true);
    assert_eq!(value_receipt["result"]["evidence"]["valueMatches"], true);
    assert!(value_wait_reads_after > value_wait_reads_before);
    assert_eq!(value_direct_replay["ok"], true, "{value_direct_replay:?}");
    assert_eq!(value_direct_replay["evidence"]["stepsRun"], 0);
    assert_eq!(value_wait_reads_after_replay, value_wait_reads_after);
    assert_eq!(value_session["ok"], true, "{value_session:?}");
    assert_eq!(value_session["evidence"]["stepReceipts"]["2"]["sessionFromStep"], 1);
    assert_eq!(value_session["evidence"]["stepReceipts"]["2"]["result"]["evidence"]["valueMatches"], true);
    assert_eq!(value_session["data"]["observationStops"]["3"]["nativeHandlerRemovalAcknowledged"], true);
    for receipt in [&value_direct_preview, &value_direct_result, &value_direct_replay, &value_session] {
        assert!(!serde_json::to_string(receipt).unwrap().contains("value-workflow-observed"), "{receipt:?}");
    }
    assert!(!log.as_ref().unwrap().contains("value-workflow-observed"));
    assert_eq!(planned["ok"], true, "{planned:?}");
    assert_eq!(planned["data"]["windowBindings"], json!({"1":0}));
    assert_eq!(planned["evidence"]["stepsRun"], 0);
    assert_eq!(waited["ok"], true, "{waited:?}");
    assert_eq!(waited["data"]["stepsRun"], 2);
    assert!(waited["data"].get("observationSessionIds").is_none());
    let receipts = &waited["evidence"]["stepReceipts"];
    assert_eq!(receipts["0"]["windowsCount"], 1);
    assert_eq!(receipts["0"]["windowBindingSatisfied"], true);
    assert_eq!(receipts["1"]["windowFromStep"], 0);
    assert_eq!(receipts["1"]["result"]["evidence"]["conditionVerified"], true);
    assert!(after_wait > before_wait);
    let direct_id = waited["data"]["targetIds"]["1"].as_str().unwrap();
    assert_eq!(historical["ok"], true, "{historical:?}");
    assert_eq!(historical["data"]["replayed"], true);
    assert_eq!(historical["data"]["targetIds"], json!({"1":direct_id}));
    assert_eq!(historical["evidence"]["stepsRun"], 0);
    assert_eq!(after_replay, after_wait);
    assert_eq!(cached["ok"], true, "{cached:?}");
    assert_eq!(cached["data"]["cacheOnly"], true);
    assert_eq!(cached["data"]["target"]["windowHandleHash"], hash);

    assert_eq!(resolved["ok"], true, "{resolved:?}");
    assert_eq!(resolved["data"]["stepsRun"], 2);
    assert!(resolved["data"].get("observationSessionIds").is_none());
    assert_eq!(resolved["evidence"]["stepReceipts"]["1"]["windowFromStep"], 0);
    assert!(after_resolve > before_resolve);
    assert_eq!(resolved_preview["ok"], true, "{resolved_preview:?}");
    assert_eq!(resolved_preview["data"]["cacheOnly"], true);
    assert_eq!(resolved_preview["data"]["target"]["windowHandleHash"], hash);

    assert_eq!(result["ok"], true, "{result:?}");
    assert_eq!(result["data"]["stepsRun"], 4);
    let receipts = &result["evidence"]["stepReceipts"];
    assert_eq!(receipts["0"]["result"]["evidence"]["windowMatchCount"], 1);
    assert_eq!(receipts["0"]["windowBindingSatisfied"], true);
    assert_eq!(receipts["1"]["windowFromStep"], 0);
    assert_eq!(receipts["1"]["result"]["evidence"]["nativeUiaEvents"]["windowHandleHash"], hash);
    let stop = &result["data"]["observationStops"]["3"];
    assert_eq!(stop["releasedBuffers"], true);
    assert_eq!(stop["nativeHandlerRemovalAcknowledged"], true);

    let id = result["data"]["targetIds"]["2"].as_str().unwrap();
    assert_eq!(result["data"]["targetIds"], json!({"2":id}));
    assert_eq!(replay["data"]["targetIds"], json!({"2":id}));
    assert_eq!(replay["evidence"]["stepsRun"], 0);
    let log = log.unwrap();
    assert!(!log.contains(id));
    assert!(!log.contains(direct_id));
    let preview = runtime.run_tool("target.preview", &json!({"targetId":id}));
    assert_eq!(preview["ok"], true);
    assert_eq!(preview["data"]["cacheOnly"], true);
    assert_eq!(preview["data"]["target"]["windowHandleHash"], hash);
}

#[test]
fn native_wait_rechecks_expected_state_preserves_events_and_cancels_with_its_session() {
    let before = SessionSnapshot::capture();
    let input_before = last_input_tick();
    let mut fixture = Fixture::start();
    let hash = hash_handle_from_hwnd(fixture.hwnd);
    let runtime = Arc::new(Runtime::new(RuntimeEnv::new()));
    let selector = json!({
        "windowHandleHash": format!(" {} ", hash.to_ascii_uppercase()),
        "processId": std::process::id(), "limit": 1,
    });
    let listed = runtime.run_tool("window.list", &selector);
    assert_eq!(listed["ok"], true);
    assert_eq!(listed["data"]["windowHandleHash"], hash);
    assert_eq!(listed["data"]["windows"][0]["processId"], std::process::id());
    assert_eq!(listed["evidence"]["route"], "win32-window-query");
    for (field, value) in [("className", "WcmNativeUiaEvents_NotTheFixture"), ("windowHandleHash", "not-a-window")] {
        let mut mismatch = selector.clone();
        mismatch[field] = json!(value);
        let absent = runtime.run_tool("window.list", &mismatch);
        assert_eq!(absent["ok"], true);
        assert_eq!(absent["data"]["count"], 0);
        assert_eq!(absent["data"]["observationCompleted"], true);
        assert!(absent["data"].get("windowHandleHash").is_none());
    }
    check_workflow_wait_binding(&hash, &fixture);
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
    assert_eq!(periodic["data"]["uiaStateIdentityMatched"], true);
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
    let (before, input_before) = quiet_session_before_fixture();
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
    assert_eq!(duplicate.error.code, "validation_failed");
    assert!(duplicate.cleanup.is_none());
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
        let summary = crate::result::apply_evidence_level(last_snapshot.clone(), None, None);
        for event in last_snapshot["data"]["deltaEvents"].as_array().unwrap() {
            assert_eq!(&summary["evidence"]["nativeUiaReceipts"][event["seq"].to_string()], event);
        }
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
    assert!(page["evidence"].get("nativeUiaReceipts").is_none());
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
    let summary = crate::result::apply_evidence_level(remaining, None, None);
    for event in &deltas {
        assert_eq!(&summary["evidence"]["nativeUiaReceipts"][event["seq"].to_string()], event);
    }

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

    // Use the public observe.start minimum TTL. This verifies autonomous expiry,
    // not an unsupported 100ms budget for native COM registration. Setup expiry
    // is covered separately by the controlled registration tests.
    let ttl_duration = Duration::from_secs(1);
    let ttl_started = Instant::now();
    let ttl = subscribe("fixture-ttl", &hash, ttl_duration).unwrap();
    assert_eq!(ttl.status()["registrationAcknowledgements"], json!(2));
    let deadline = ttl_started + ttl_duration + Duration::from_secs(2);
    while ttl.status()["registrationState"] != json!("closed") && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(ttl.status()["registrationState"], json!("closed"));
    assert!(ttl_started.elapsed() >= ttl_duration);
    assert_eq!(ttl.status()["pendingHandlerCount"], json!(0));
    assert_eq!(ttl.status()["cleanupAcknowledgements"], json!(2));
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
        before_fixture_cleanup, before,
        "native UIA fixture changed foreground or cursor before cleanup"
    );
    assert_eq!(
        input_before_cleanup,
        Some(input_before),
        "native UIA fixture changed the last-input tick before cleanup"
    );
    assert_eq!(
        after, before,
        "native UIA fixture changed session endpoints"
    );
    assert_eq!(
        input_after,
        Some(input_before),
        "native UIA fixture changed the last-input tick"
    );
    assert!(
        !target_was_foreground,
        "native UIA fixture became foreground before cleanup"
    );
    assert!(
        signals
            .iter()
            .all(|event| event["eventSource"] == Value::String("uia-native".to_string()))
    );
}
