//! Thread-bound WinRT initialization and deterministic resource teardown.

use std::marker::PhantomData;
use std::ops::Deref;
use std::rc::Rc;

use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};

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

/// Close an acquired WinRT resource on normal return and on subsequent errors.
pub(crate) struct WinRtCloseGuard<T> {
    value: T,
    close: fn(&T) -> windows::core::Result<()>,
}

impl<T> WinRtCloseGuard<T> {
    pub(crate) fn new(value: T, close: fn(&T) -> windows::core::Result<()>) -> Self {
        Self { value, close }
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
        // Teardown must not replace the original provider error or panic.
        let _ = (self.close)(&self.value);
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
        fn fail_after_acquisition(log: Rc<RefCell<Vec<&'static str>>>) -> Result<(), &'static str> {
            let _resource = WinRtCloseGuard::new(TestResource(log), close);
            Err("original provider failure")
        }
        let log = Rc::new(RefCell::new(Vec::new()));
        assert_eq!(
            fail_after_acquisition(log.clone()),
            Err("original provider failure")
        );
        assert_eq!(*log.borrow(), vec!["closed", "released"]);
    }
}
