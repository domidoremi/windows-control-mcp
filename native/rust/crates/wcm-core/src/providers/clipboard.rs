#[cfg(windows)]
mod imp {
    use std::thread;
    use std::time::Duration;

    use serde_json::{Value, json};
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable,
        OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };

    use crate::providers::ProviderError;
    use crate::types::JsonObject;

    const CF_UNICODETEXT: u32 = 13;

    struct ClipboardGuard;

    impl ClipboardGuard {
        fn open_with_retry() -> Result<Self, ProviderError> {
            let mut last_err = String::new();
            for attempt in 0..5 {
                if unsafe { OpenClipboard(None) }.is_ok() {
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
        let _guard = ClipboardGuard::open_with_retry()?;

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
        let byte_size = (units.len() + 1)
            .checked_mul(2)
            .ok_or_else(|| ProviderError::unavailable("clipboard text is too large"))?;

        let _guard = ClipboardGuard::open_with_retry()?;
        unsafe { EmptyClipboard() }
            .map_err(|err| ProviderError::unavailable(format!("EmptyClipboard failed: {err}")))?;

        let hglobal = unsafe { GlobalAlloc(GMEM_MOVEABLE, byte_size) }
            .map_err(|err| ProviderError::unavailable(format!("GlobalAlloc failed: {err}")))?;

        {
            let lock = match GlobalLockGuard::lock(hglobal) {
                Ok(l) => l,
                Err(err) => {
                    let _ = unsafe { GlobalFree(Some(hglobal)) };
                    return Err(err);
                }
            };
            let dest =
                unsafe { std::slice::from_raw_parts_mut(lock.ptr.cast::<u16>(), units.len() + 1) };
            dest[..units.len()].copy_from_slice(&units);
            dest[units.len()] = 0;
        }

        if let Err(err) = unsafe { SetClipboardData(CF_UNICODETEXT, Some(HANDLE(hglobal.0))) } {
            let _ = unsafe { GlobalFree(Some(hglobal)) };
            return Err(ProviderError::unavailable(format!(
                "SetClipboardData failed: {err}"
            )));
        }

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
