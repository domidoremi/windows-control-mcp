//! Thread-bound WinRT initialization and deterministic resource teardown.

use std::marker::PhantomData;
use std::ops::Deref;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::json;
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_PIN,
    LOAD_LIBRARY_SEARCH_SYSTEM32, GetModuleFileNameW, GetModuleHandleExW, LoadLibraryExW,
};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};

use crate::types::JsonObject;

pub(super) fn system_module_path(name: &str) -> Result<Vec<u16>, String> {
    let mut directory = vec![0u16; 260];
    let mut len = unsafe { GetSystemDirectoryW(Some(&mut directory)) } as usize;
    if len >= directory.len() && len < 32_768 {
        directory.resize(len + 1, 0);
        len = unsafe { GetSystemDirectoryW(Some(&mut directory)) } as usize;
    }
    if len == 0 {
        return Err(format!("GetSystemDirectoryW failed: {}", windows::core::Error::from_win32()));
    }
    if len >= directory.len() {
        return Err("GetSystemDirectoryW returned an incomplete system directory".to_string());
    }
    directory.truncate(len);
    directory.extend(format!("\\{name}\0").encode_utf16());
    Ok(directory)
}

pub(super) fn loaded_module_path(module: HMODULE) -> Result<Vec<u16>, String> {
    let mut path = vec![0u16; 260];
    loop {
        let len = unsafe { GetModuleFileNameW(Some(module), &mut path) } as usize;
        if len == 0 {
            return Err(format!("GetModuleFileNameW failed: {}", windows::core::Error::from_win32()));
        }
        if len < path.len() {
            path.truncate(len);
            return Ok(path);
        }
        if path.len() >= 32_768 {
            return Err("GetModuleFileNameW returned an incomplete module path".to_string());
        }
        path.resize((path.len() * 2).min(32_768), 0);
    }
}

pub(super) fn validate_system_module_path(expected: &[u16], actual: &[u16]) -> Result<(), String> {
    if unsafe { CompareStringOrdinal(expected, actual, true) } != CSTR_EQUAL {
        return Err(format!(
            "System module path mismatch: expected={} actual={}",
            String::from_utf16_lossy(expected), String::from_utf16_lossy(actual),
        ));
    }
    Ok(())
}

pub(super) fn pin_system_module(name: &'static str) -> Result<(), String> {
    let path = system_module_path(name)?;
    let module = unsafe {
        LoadLibraryExW(
            windows::core::PCWSTR(path.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    }.map_err(|error| format!("Load system {name} failed: {error}"))?;
    let pin = (|| {
        validate_system_module_path(&path[..path.len() - 1], &loaded_module_path(module)?)?;
        let mut pinned = HMODULE::default();
        unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN,
                windows::core::PCWSTR(module.0.cast()), &mut pinned,
            )
        }.map_err(|error| format!("Pin system {name} failed: {error}"))
    })();
    // Also release the load reference if path validation or PIN failed.
    let release = unsafe { FreeLibrary(module) };
    pin?;
    release.map_err(|error| format!("Release initial {name} load reference failed: {error}"))?;
    Ok(())
}

/// Declare this guard before WinRT objects so they are released before apartment teardown.
/// An incompatible apartment remains the caller's responsibility and returns an error.
pub(crate) struct WinRtApartmentGuard {
    _thread_bound: PhantomData<Rc<()>>,
}

impl WinRtApartmentGuard {
    pub(crate) fn initialize_mta() -> windows::core::Result<Self> {
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }?;
        Ok(Self {
            _thread_bound: PhantomData,
        })
    }
}

impl Drop for WinRtApartmentGuard {
    fn drop(&mut self) {
        // Every successful RoInitialize, including S_FALSE, owns one matching teardown.
        unsafe { RoUninitialize() };
    }
}

#[derive(Debug, Clone)]
struct NativeCleanupFailure {
    resource: &'static str,
    hresult: i32,
    message: String,
}

/// Native cleanup acknowledgements do not independently verify resource release.
#[derive(Debug, Clone, Default)]
pub(crate) struct NativeCleanupReport {
    registered: u32,
    pending: Vec<&'static str>,
    attempts: u32,
    acknowledgements: u32,
    failures: Vec<NativeCleanupFailure>,
    observation_failed: bool,
}

impl NativeCleanupReport {
    fn observation_complete(&self) -> bool {
        !self.observation_failed && self.pending.is_empty()
    }

    pub(crate) fn has_failure(&self) -> bool {
        !self.observation_complete() || !self.failures.is_empty()
    }

    pub(crate) fn payload(&self) -> JsonObject {
        let acknowledged = if !self.failures.is_empty() {
            Some(false)
        } else if !self.observation_complete() || self.attempts == 0 {
            None
        } else {
            Some(self.attempts == self.acknowledgements)
        };
        let mut payload = JsonObject::new();
        payload.insert("registeredPrimitives".to_string(), json!(self.registered));
        payload.insert("pendingPrimitives".to_string(), json!(self.pending));
        payload.insert("attempted".to_string(), json!(self.attempts > 0));
        payload.insert("primitiveAttempts".to_string(), json!(self.attempts));
        payload.insert(
            "primitiveAcknowledgements".to_string(),
            json!(self.acknowledgements),
        );
        payload.insert("apiAcknowledged".to_string(), json!(acknowledged));
        payload.insert("observationComplete".to_string(), json!(self.observation_complete()));
        payload.insert("resourceReleaseVerified".to_string(), json!(false));
        payload.insert(
            "verificationScope".to_string(),
            json!("native_cleanup_api_acknowledgements"),
        );
        payload.insert("errors".to_string(), json!(self.failures.iter().map(|failure| {
            json!({
                "resource": failure.resource,
                "hresult": format!("0x{:08X}", failure.hresult as u32),
                "message": failure.message,
            })
        }).collect::<Vec<_>>()));
        payload
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct NativeCleanupLog(Arc<Mutex<NativeCleanupReport>>);

impl NativeCleanupLog {
    fn lock(&self) -> MutexGuard<'_, NativeCleanupReport> {
        match self.0.lock() {
            Ok(report) => report,
            Err(poisoned) => {
                let mut report = poisoned.into_inner();
                report.observation_failed = true;
                report
            }
        }
    }

    pub(crate) fn register(&self, resource: &'static str) {
        let mut report = self.lock();
        report.registered += 1;
        report.pending.push(resource);
    }

    pub(crate) fn record(&self, resource: &'static str, result: windows::core::Result<()>) {
        let mut report = self.lock();
        if let Some(index) = report.pending.iter().rposition(|name| *name == resource) {
            report.pending.remove(index);
        } else {
            report.observation_failed = true;
        }
        report.attempts += 1;
        match result {
            Ok(()) => report.acknowledgements += 1,
            Err(error) => report.failures.push(NativeCleanupFailure {
                resource,
                hresult: error.code().0,
                message: error.to_string(),
            }),
        }
    }

    /// Read only after the operation's resource guards have left their scope.
    pub(crate) fn snapshot(&self) -> NativeCleanupReport {
        self.lock().clone()
    }
}

/// Close once on normal return and errors, retaining the native acknowledgement.
pub(crate) struct WinRtCloseGuard<T> {
    value: T,
    close: fn(&T) -> windows::core::Result<()>,
    resource: &'static str,
    cleanup: NativeCleanupLog,
}

impl<T> WinRtCloseGuard<T> {
    pub(crate) fn new(
        value: T,
        close: fn(&T) -> windows::core::Result<()>,
        resource: &'static str,
        cleanup: &NativeCleanupLog,
    ) -> Self {
        cleanup.register(resource);
        Self { value, close, resource, cleanup: cleanup.clone() }
    }
}

impl<T> Deref for WinRtCloseGuard<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        &self.value
    }
}

impl<T> Drop for WinRtCloseGuard<T> {
    fn drop(&mut self) {
        // Record separately; teardown must not replace the original error or panic.
        self.cleanup.record(self.resource, (self.close)(&self.value));
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};

    use super::*;

    struct StaGuard;

    impl StaGuard {
        fn initialize() -> windows::core::Result<Self> {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok()?;
            Ok(Self)
        }
    }

    impl Drop for StaGuard {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }

    #[test]
    fn nested_mta_initialization_balances_each_success() {
        std::thread::spawn(|| {
            let first = WinRtApartmentGuard::initialize_mta().unwrap();
            let second = WinRtApartmentGuard::initialize_mta().unwrap();
            drop(second);
            assert_eq!(
                StaGuard::initialize().err().unwrap().code(),
                RPC_E_CHANGED_MODE
            );
            drop(first);
            // A leaked nested MTA reference would reject this apartment change.
            let _sta = StaGuard::initialize().unwrap();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn incompatible_apartment_is_reported_without_uninitializing_the_caller() {
        std::thread::spawn(|| {
            let sta = StaGuard::initialize().unwrap();
            assert_eq!(
                WinRtApartmentGuard::initialize_mta().err().unwrap().code(),
                RPC_E_CHANGED_MODE
            );
            let nested_sta = StaGuard::initialize().unwrap();
            drop(nested_sta);
            assert!(WinRtApartmentGuard::initialize_mta().is_err());
            drop(sta);
            let _mta = WinRtApartmentGuard::initialize_mta().unwrap();
        })
        .join()
        .unwrap();
    }

    struct TestResource(Rc<RefCell<Vec<&'static str>>>);

    impl Drop for TestResource {
        fn drop(&mut self) {
            self.0.borrow_mut().push("released");
        }
    }

    fn close(resource: &TestResource) -> windows::core::Result<()> {
        resource.0.borrow_mut().push("closed");
        Ok(())
    }

    #[test]
    fn early_error_closes_resource_before_releasing_its_reference() {
        fn fail_after_acquisition(
            log: Rc<RefCell<Vec<&'static str>>>,
            cleanup: &NativeCleanupLog,
        ) -> Result<(), &'static str> {
            let _resource = WinRtCloseGuard::new(TestResource(log), close, "TestResource.Close", cleanup);
            Err("original provider failure")
        }
        let log = Rc::new(RefCell::new(Vec::new()));
        let cleanup = NativeCleanupLog::default();
        assert_eq!(
            fail_after_acquisition(log.clone(), &cleanup),
            Err("original provider failure")
        );
        assert_eq!(*log.borrow(), vec!["closed", "released"]);
        let report = cleanup.snapshot().payload();
        assert_eq!(report["primitiveAttempts"], json!(1));
        assert_eq!(report["primitiveAcknowledgements"], json!(1));
        assert_eq!(report["apiAcknowledged"], json!(true));
        assert_eq!(report["resourceReleaseVerified"], json!(false));
    }

    fn reject_close(resource: &TestResource) -> windows::core::Result<()> {
        resource.0.borrow_mut().push("close_rejected");
        Err(windows::core::Error::new(
            windows::Win32::Foundation::E_FAIL,
            "controlled native close failure",
        ))
    }

    #[test]
    fn rejected_close_retains_original_failure_and_releases_the_local_reference_once() {
        let log = Rc::new(RefCell::new(Vec::new()));
        let cleanup = NativeCleanupLog::default();
        let result: Result<(), &str> = {
            let _resource = WinRtCloseGuard::new(
                TestResource(log.clone()), reject_close, "TestResource.Close", &cleanup,
            );
            Err("original provider failure")
        };
        assert_eq!(result, Err("original provider failure"));
        assert_eq!(*log.borrow(), vec!["close_rejected", "released"]);
        let report = cleanup.snapshot();
        assert!(report.has_failure());
        let payload = report.payload();
        assert_eq!(payload["primitiveAttempts"], json!(1));
        assert_eq!(payload["primitiveAcknowledgements"], json!(0));
        assert_eq!(payload["apiAcknowledged"], json!(false));
        assert_eq!(payload["errors"][0]["resource"], json!("TestResource.Close"));
        assert_eq!(payload["errors"][0]["hresult"], json!("0x80004005"));
        assert!(payload["errors"][0]["message"].as_str().unwrap()
            .contains("controlled native close failure"));
        assert_eq!(payload["resourceReleaseVerified"], json!(false));
    }

    #[test]
    fn no_native_cleanup_attempt_does_not_claim_acknowledgement() {
        let report = NativeCleanupLog::default().snapshot();
        assert!(!report.has_failure());
        let payload = report.payload();
        assert_eq!(payload["registeredPrimitives"], json!(0));
        assert_eq!(payload["pendingPrimitives"], json!([]));
        assert_eq!(payload["observationComplete"], json!(true));
        assert_eq!(payload["attempted"], json!(false));
        assert_eq!(payload["apiAcknowledged"], json!(null));
        assert_eq!(payload["resourceReleaseVerified"], json!(false));
    }

    #[test]
    fn incomplete_guard_scope_does_not_promote_partial_acknowledgements() {
        let cleanup = NativeCleanupLog::default();
        let log = Rc::new(RefCell::new(Vec::new()));
        let first = WinRtCloseGuard::new(TestResource(log.clone()), close, "Device.Close", &cleanup);
        let pending = cleanup.snapshot();
        assert!(pending.has_failure());
        assert_eq!(pending.payload()["primitiveAttempts"], json!(0));
        assert_eq!(pending.payload()["pendingPrimitives"], json!(["Device.Close"]));
        drop(WinRtCloseGuard::new(TestResource(log), close, "Device.Close", &cleanup));
        let partial = cleanup.snapshot().payload();
        assert_eq!(partial["registeredPrimitives"], json!(2));
        assert_eq!(partial["pendingPrimitives"], json!(["Device.Close"]));
        assert_eq!(partial["primitiveAcknowledgements"], json!(1));
        assert_eq!(partial["observationComplete"], json!(false));
        assert_eq!(partial["apiAcknowledged"], json!(null));
        drop(first);
        let complete = cleanup.snapshot();
        assert!(!complete.has_failure());
        assert_eq!(complete.payload()["apiAcknowledged"], json!(true));
        assert_eq!(complete.payload()["pendingPrimitives"], json!([]));
    }

    #[test]
    fn unmatched_acknowledgement_cannot_replace_a_missing_event_removal() {
        let cleanup = NativeCleanupLog::default();
        cleanup.register("RemoveFrameArrived");
        cleanup.record("Device.Close", Ok(()));
        let report = cleanup.snapshot();
        assert!(report.has_failure());
        assert_eq!(report.payload()["pendingPrimitives"], json!(["RemoveFrameArrived"]));
        cleanup.record("RemoveFrameArrived", Ok(()));
        assert!(cleanup.snapshot().has_failure());
        assert_eq!(cleanup.snapshot().payload()["apiAcknowledged"], json!(null));
    }

    #[test]
    fn poisoned_cleanup_observation_retains_close_failure_without_panicking_during_drop() {
        let cleanup = NativeCleanupLog::default();
        let poison = std::panic::catch_unwind(|| {
            let _report = cleanup.0.lock().unwrap();
            panic!("controlled cleanup observer poison");
        });
        assert!(poison.is_err());
        let log = Rc::new(RefCell::new(Vec::new()));
        drop(WinRtCloseGuard::new(
            TestResource(log.clone()), reject_close, "TestResource.Close", &cleanup,
        ));
        let report = cleanup.snapshot();
        assert!(report.has_failure());
        let payload = report.payload();
        assert_eq!(payload["observationComplete"], json!(false));
        assert_eq!(payload["apiAcknowledged"], json!(false));
        assert_eq!(payload["errors"].as_array().unwrap().len(), 1);
        assert_eq!(*log.borrow(), vec!["close_rejected", "released"]);
    }
}
