fn prepare_before_replace<T>(
    prepare: impl FnOnce() -> Result<T, crate::providers::ProviderError>,
    replace: impl FnOnce(T) -> Result<(), crate::providers::ProviderError>,
) -> Result<(), crate::providers::ProviderError> {
    let prepared = prepare()?;
    replace(prepared)
}

fn empty_then_set<T>(
    prepared: T,
    empty: impl FnOnce() -> Result<(), crate::providers::ProviderError>,
    set: impl FnOnce(T) -> Result<(), crate::providers::ProviderError>,
) -> Result<(), crate::providers::ProviderError> {
    empty()?;
    set(prepared).map_err(|mut error| {
        error.payload.insert("clipboardEmptied".into(), serde_json::json!(true));
        error
    })
}

#[cfg(test)]
mod replacement_tests {
    use std::cell::RefCell;

    use super::*;

    #[test]
    fn clipboard_replacement_prepares_data_before_touching_existing_contents() {
        let stages = RefCell::new(Vec::new());

        let result = prepare_before_replace(
            || {
                stages.borrow_mut().push("prepare");
                Ok(vec![1, 2, 3])
            },
            |prepared| {
                assert_eq!(prepared, [1, 2, 3]);
                stages.borrow_mut().push("replace");
                Ok(())
            },
        );

        assert!(result.is_ok());
        assert_eq!(*stages.borrow(), ["prepare", "replace"]);
    }

    #[test]
    fn clipboard_preparation_failure_never_starts_replacement() {
        let replaced = std::cell::Cell::new(false);

        let result = prepare_before_replace(
            || -> Result<(), crate::providers::ProviderError> {
                Err(crate::providers::ProviderError::unavailable(
                    "controlled allocation failure",
                ))
            },
            |_| {
                replaced.set(true);
                Ok(())
            },
        );

        assert_eq!(result.unwrap_err().message, "controlled allocation failure");
        assert!(!replaced.get());
    }

    #[test]
    fn clipboard_replacement_failure_preserves_partial_effect_evidence() {
        let stages = RefCell::new(Vec::new());
        let result = empty_then_set(
            "prepared text",
            || {
                stages.borrow_mut().push("empty");
                Ok(())
            },
            |prepared| {
                stages.borrow_mut().push("set");
                assert_eq!(prepared, "prepared text");
                Err(crate::providers::ProviderError::unavailable(
                    "controlled replacement failure",
                ))
            },
        );

        let error = result.unwrap_err();
        assert_eq!(*stages.borrow(), ["empty", "set"]);
        assert_eq!(error.payload["clipboardEmptied"], true);
        assert_eq!(error.message, "controlled replacement failure");
    }

    #[test]
    fn clipboard_empty_failure_does_not_attempt_to_set_new_contents() {
        let set_called = std::cell::Cell::new(false);

        let result = empty_then_set(
            "prepared text",
            || Err(crate::providers::ProviderError::unavailable("controlled clear failure")),
            |_| {
                set_called.set(true);
                Ok(())
            },
        );

        let error = result.unwrap_err();
        assert!(!set_called.get());
        assert!(error.payload.get("clipboardEmptied").is_none());
    }

    #[test]
    fn clipboard_replacement_success_clears_once_and_sets_the_prepared_value_once() {
        let stages = RefCell::new(Vec::new());

        let result = empty_then_set(
            vec![1, 2, 3],
            || {
                stages.borrow_mut().push("empty");
                Ok(())
            },
            |prepared| {
                stages.borrow_mut().push("set");
                assert_eq!(prepared, [1, 2, 3]);
                Ok(())
            },
        );

        assert!(result.is_ok());
        assert_eq!(*stages.borrow(), ["empty", "set"]);
    }
}

#[cfg(windows)]
mod imp {
    use std::thread;
    use std::time::Duration;

    use serde_json::{Value, json};
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable,
        OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_POPUP,
    };
    use windows::core::w;

    use crate::providers::ProviderError;
    use crate::types::JsonObject;

    const CF_UNICODETEXT: u32 = 13;

    struct ClipboardGuard;

    impl ClipboardGuard {
        fn open_with_retry(owner: Option<HWND>) -> Result<Self, ProviderError> {
            let mut last_err = String::new();
            for attempt in 0..5 {
                if unsafe { OpenClipboard(owner) }.is_ok() {
                    return Ok(Self);
                }
                last_err = format!("OpenClipboard failed (attempt {})", attempt + 1);
                if attempt < 4 {
                    thread::sleep(Duration::from_millis(20));
                }
            }
            Err(ProviderError::unavailable(last_err))
        }
    }

    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            let _ = unsafe { CloseClipboard() };
        }
    }

    struct GlobalLockGuard {
        handle: HGLOBAL,
        ptr: *mut std::ffi::c_void,
    }

    impl GlobalLockGuard {
        fn lock(handle: HGLOBAL) -> Result<Self, ProviderError> {
            let ptr = unsafe { GlobalLock(handle) };
            if ptr.is_null() {
                return Err(ProviderError::unavailable("GlobalLock(clipboard) failed"));
            }
            Ok(Self { handle, ptr })
        }
    }

    impl Drop for GlobalLockGuard {
        fn drop(&mut self) {
            let _ = unsafe { GlobalUnlock(self.handle) };
        }
    }

    struct GlobalMemoryGuard(HGLOBAL);

    impl GlobalMemoryGuard {
        fn allocate(byte_size: usize) -> Result<Self, ProviderError> {
            let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, byte_size) }
                .map_err(|err| ProviderError::unavailable(format!("GlobalAlloc failed: {err}")))?;
            Ok(Self(handle))
        }

        fn transfer_to_clipboard(self) {
            std::mem::forget(self);
        }
    }

    impl Drop for GlobalMemoryGuard {
        fn drop(&mut self) {
            let _ = unsafe { GlobalFree(Some(self.0)) };
        }
    }

    struct ClipboardOwnerWindow(HWND);

    impl ClipboardOwnerWindow {
        fn create() -> Result<Self, ProviderError> {
            // EmptyClipboard needs a real owner; an ownerless clipboard cannot accept SetClipboardData.
            let hwnd = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("STATIC"),
                    w!("Windows Control MCP clipboard owner"),
                    WS_POPUP,
                    0,
                    0,
                    0,
                    0,
                    None,
                    None,
                    None,
                    None,
                )
            }
            .map_err(|err| {
                ProviderError::unavailable(format!("Clipboard owner window creation failed: {err}"))
            })?;
            Ok(Self(hwnd))
        }
    }

    impl Drop for ClipboardOwnerWindow {
        fn drop(&mut self) {
            let _ = unsafe { DestroyWindow(self.0) };
        }
    }

    fn truncate_utf16_units(units: &[u16], max_chars: usize) -> &[u16] {
        if max_chars == 0 || units.is_empty() {
            return &[];
        }
        if units.len() <= max_chars {
            return units;
        }
        let truncated = &units[..max_chars];
        if let Some(&last) = truncated.last()
            && (0xD800..=0xDBFF).contains(&last)
        {
            return &truncated[..truncated.len() - 1];
        }
        truncated
    }

    pub fn clipboard_get(max_chars: usize, include_text: bool) -> Result<JsonObject, ProviderError> {
        let safe_max = max_chars.min(200_000);
        let _guard = ClipboardGuard::open_with_retry(None)?;

        let mut clipboard = JsonObject::new();
        clipboard.insert("type".to_string(), json!("text"));
        clipboard.insert("length".to_string(), json!(0));

        if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) }.is_err() {
            if include_text {
                clipboard.insert("text".to_string(), json!(""));
            }
            return Ok(clipboard_payload(clipboard));
        }

        let handle = unsafe { GetClipboardData(CF_UNICODETEXT) }
            .map_err(|err| ProviderError::unavailable(format!("GetClipboardData failed: {err}")))?;
        let hglobal = HGLOBAL(handle.0);
        let lock = GlobalLockGuard::lock(hglobal)?;
        let byte_size = unsafe { GlobalSize(hglobal) };
        let max_units = byte_size / 2;
        let units = if max_units == 0 {
            Vec::new()
        } else {
            let raw_slice =
                unsafe { std::slice::from_raw_parts(lock.ptr.cast::<u16>(), max_units) };
            let nul_pos = raw_slice.iter().position(|&u| u == 0).unwrap_or(max_units);
            raw_slice[..nul_pos].to_vec()
        };
        drop(lock);

        clipboard.insert("length".to_string(), json!(units.len()));
        if include_text {
            let text = String::from_utf16_lossy(truncate_utf16_units(&units, safe_max));
            clipboard.insert("text".to_string(), json!(text));
        }
        Ok(clipboard_payload(clipboard))
    }

    pub fn clipboard_set(text: &str) -> Result<JsonObject, ProviderError> {
        let units: Vec<u16> = text.encode_utf16().collect();
        let byte_size = units
            .len()
            .checked_add(1)
            .and_then(|unit_count| unit_count.checked_mul(2))
            .ok_or_else(|| ProviderError::unavailable("clipboard text is too large"))?;

        super::prepare_before_replace(
            || {
                let memory = GlobalMemoryGuard::allocate(byte_size)?;
                let lock = GlobalLockGuard::lock(memory.0)?;
                let dest = unsafe {
                    std::slice::from_raw_parts_mut(lock.ptr.cast::<u16>(), units.len() + 1)
                };
                dest[..units.len()].copy_from_slice(&units);
                dest[units.len()] = 0;
                drop(lock);
                Ok(memory)
            },
            |memory| {
                let owner = ClipboardOwnerWindow::create()?;
                let _guard = ClipboardGuard::open_with_retry(Some(owner.0))?;
                super::empty_then_set(
                    memory,
                    || unsafe { EmptyClipboard() }.map_err(|err| {
                        ProviderError::unavailable(format!("EmptyClipboard failed: {err}"))
                    }),
                    |memory| match unsafe {
                        SetClipboardData(CF_UNICODETEXT, Some(HANDLE(memory.0.0)))
                    } {
                        Ok(_) => {
                            memory.transfer_to_clipboard();
                            Ok(())
                        }
                        Err(err) => Err(ProviderError::unavailable(format!(
                            "SetClipboardData failed after clearing the clipboard: {err}"
                        ))),
                    },
                )
            },
        )?;

        let mut out = JsonObject::new();
        out.insert("type".to_string(), json!("text"));
        out.insert("length".to_string(), json!(units.len()));
        Ok(out)
    }

    fn clipboard_payload(clipboard: JsonObject) -> JsonObject {
        let mut out = JsonObject::new();
        out.insert("ok".to_string(), json!(true));
        out.insert("provider".to_string(), json!("windows-rust"));
        out.insert("mode".to_string(), json!("rust-win32"));
        out.insert("clipboard".to_string(), Value::Object(clipboard));
        out
    }
}

#[cfg(windows)]
pub use imp::{clipboard_get, clipboard_set};

#[cfg(not(windows))]
pub fn clipboard_get(
    _max_chars: usize,
    _include_text: bool,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "Win32 clipboard provider is only available on Windows.",
    ))
}

#[cfg(not(windows))]
pub fn clipboard_set(
    _text: &str,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "Win32 clipboard provider is only available on Windows.",
    ))
}
