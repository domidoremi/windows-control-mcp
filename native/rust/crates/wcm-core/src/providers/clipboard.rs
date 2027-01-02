#[cfg(any(windows, test))]
fn checked_sequence_number(sequence: u32) -> Result<u32, crate::providers::ProviderError> {
    if sequence != 0 { return Ok(sequence); }
    let mut error = crate::providers::ProviderError::unavailable(
        "Clipboard sequence number is unavailable.",
    );
    error.payload.insert("observedSequenceNumber".into(), serde_json::Value::Null);
    error.payload.insert("sequenceObservation".into(), serde_json::json!("unavailable"));
    Err(error)
}

#[cfg(any(windows, test))]
fn prepare_before_replace<T>(
    prepare: impl FnOnce() -> Result<T, crate::providers::ProviderError>,
    replace: impl FnOnce(T) -> Result<(), crate::providers::ProviderError>,
) -> Result<(), crate::providers::ProviderError> {
    let prepared = prepare()?;
    replace(prepared)
}

#[cfg(any(windows, test))]
fn empty_then_set<T>(
    prepared: T,
    empty: impl FnOnce() -> Result<(), crate::providers::ProviderError>,
    set: impl FnOnce(T) -> Result<(), crate::providers::ProviderError>,
) -> Result<(), crate::providers::ProviderError> {
    empty()?;
    set(prepared).map_err(|mut error| {
        error
            .payload
            .insert("clipboardEmptied".into(), serde_json::json!(true));
        error
    })
}

#[cfg(any(windows, test))]
fn guarded_empty_then_set<T>(
    prepared: T,
    expected_sequence: Option<u32>,
    read_sequence: impl FnOnce() -> u32,
    empty: impl FnOnce() -> Result<(), crate::providers::ProviderError>,
    set: impl FnOnce(T) -> Result<(), crate::providers::ProviderError>,
) -> Result<Option<u32>, crate::providers::ProviderError> {
    let observed_sequence = if let Some(expected) = expected_sequence {
        let observed = read_sequence();
        if observed == 0 || observed != expected {
            let mut error = crate::providers::ProviderError::unavailable(
                "Clipboard sequence is unknown or changed; the clipboard was not replaced.",
            );
            error.payload.insert("expectedSequenceNumber".into(), serde_json::json!(expected));
            error.payload.insert("observedSequenceNumber".into(), serde_json::json!((observed != 0).then_some(observed)));
            error.payload.insert("sequenceMatched".into(), serde_json::json!(false));
            error.payload.insert("clipboardEmptied".into(), serde_json::json!(false));
            error.payload.insert("wroteText".into(), serde_json::json!(false));
            return Err(error);
        }
        Some(observed)
    } else {
        None
    };
    empty_then_set(prepared, empty, set).map_err(|mut error| {
        if let Some(observed) = observed_sequence {
            error.payload.insert("expectedSequenceNumber".into(), serde_json::json!(expected_sequence));
            error.payload.insert("observedSequenceNumber".into(), serde_json::json!(observed));
            error.payload.insert("sequenceMatched".into(), serde_json::json!(true));
        }
        error
    })?;
    Ok(observed_sequence)
}

#[cfg(test)]
mod replacement_tests {
    use std::cell::{Cell, RefCell};

    use super::{empty_then_set, guarded_empty_then_set, prepare_before_replace};
    use crate::providers::ProviderError;

    #[test]
    fn sequence_sample_preserves_nonzero_u32_and_never_treats_zero_as_change() {
        for sequence in [1, 42, u32::MAX] {
            assert_eq!(super::checked_sequence_number(sequence).unwrap(), sequence);
        }
        let error = super::checked_sequence_number(0).unwrap_err();
        assert_eq!(error.code, "provider_unavailable");
        assert_eq!(error.payload["observedSequenceNumber"], serde_json::Value::Null);
        assert_eq!(error.payload["sequenceObservation"], "unavailable");
    }

    #[test]
    fn clipboard_data_is_prepared_before_replacement_starts() {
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
    fn preparation_failure_does_not_start_replacement() {
        let replaced = Cell::new(false);
        let result = prepare_before_replace(
            || -> Result<(), ProviderError> {
                Err(ProviderError::unavailable("controlled allocation failure"))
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
    fn clear_failure_does_not_attempt_to_set_or_claim_clipboard_was_cleared() {
        let set_called = Cell::new(false);
        let result = empty_then_set(
            "prepared text",
            || Err(ProviderError::unavailable("controlled clear failure")),
            |_| {
                set_called.set(true);
                Ok(())
            },
        );

        let error = result.unwrap_err();
        assert!(!set_called.get());
        assert!(!error.payload.contains_key("clipboardEmptied"));
    }

    #[test]
    fn set_failure_records_that_clipboard_was_cleared() {
        let stages = RefCell::new(Vec::new());
        let result = empty_then_set(
            "prepared text",
            || {
                stages.borrow_mut().push("empty");
                Ok(())
            },
            |prepared| {
                assert_eq!(prepared, "prepared text");
                stages.borrow_mut().push("set");
                Err(ProviderError::unavailable("controlled set failure"))
            },
        );

        let error = result.unwrap_err();
        assert_eq!(*stages.borrow(), ["empty", "set"]);
        assert_eq!(error.message, "controlled set failure");
        assert_eq!(error.payload["clipboardEmptied"], serde_json::json!(true));
    }

    #[test]
    fn successful_replacement_clears_and_sets_once() {
        let stages = RefCell::new(Vec::new());
        let result = empty_then_set(
            vec![1, 2, 3],
            || {
                stages.borrow_mut().push("empty");
                Ok(())
            },
            |prepared| {
                assert_eq!(prepared, [1, 2, 3]);
                stages.borrow_mut().push("set");
                Ok(())
            },
        );

        assert!(result.is_ok());
        assert_eq!(*stages.borrow(), ["empty", "set"]);
    }

    #[test]
    fn matching_sequence_is_checked_before_clearing_and_setting() {
        let stages = RefCell::new(Vec::new());
        let result = guarded_empty_then_set(
            "prepared text", Some(42),
            || { stages.borrow_mut().push("sequence"); 42 },
            || { stages.borrow_mut().push("empty"); Ok(()) },
            |prepared| {
                assert_eq!(prepared, "prepared text");
                stages.borrow_mut().push("set");
                Ok(())
            },
        );
        assert_eq!(result.unwrap(), Some(42));
        assert_eq!(*stages.borrow(), ["sequence", "empty", "set"]);
    }

    #[test]
    fn unknown_or_changed_sequence_never_clears_or_sets() {
        for observed in [0, 41, 43] {
            let error = guarded_empty_then_set(
                (), Some(42), || observed,
                || panic!("sequence rejection must not clear the clipboard"),
                |_| panic!("sequence rejection must not set clipboard data"),
            ).unwrap_err();
            assert_eq!(error.payload["expectedSequenceNumber"], serde_json::json!(42));
            assert_eq!(error.payload["observedSequenceNumber"], serde_json::json!((observed != 0).then_some(observed)));
            for key in ["sequenceMatched", "clipboardEmptied", "wroteText"] {
                assert_eq!(error.payload[key], serde_json::json!(false));
            }
        }
    }

    #[test]
    fn unconditional_replacement_does_not_read_a_sequence() {
        let stages = RefCell::new(Vec::new());
        let result = guarded_empty_then_set(
            (), None, || panic!("unconditional writes must not require a sequence"),
            || { stages.borrow_mut().push("empty"); Ok(()) },
            |_| { stages.borrow_mut().push("set"); Ok(()) },
        );
        assert_eq!(result.unwrap(), None);
        assert_eq!(*stages.borrow(), ["empty", "set"]);
    }

    #[test]
    fn matched_sequence_preserves_clear_then_set_failure_receipt() {
        for clear_succeeds in [false, true] {
            let set_called = Cell::new(false);
            let error = guarded_empty_then_set(
                (), Some(u32::MAX), || u32::MAX,
                || if clear_succeeds { Ok(()) } else {
                    Err(ProviderError::unavailable("controlled clear failure"))
                },
                |_| {
                    set_called.set(true);
                    Err(ProviderError::unavailable("controlled set failure"))
                },
            ).unwrap_err();
            assert_eq!(set_called.get(), clear_succeeds);
            assert_eq!(error.payload["expectedSequenceNumber"], serde_json::json!(u32::MAX));
            assert_eq!(error.payload["observedSequenceNumber"], serde_json::json!(u32::MAX));
            assert_eq!(error.payload["sequenceMatched"], serde_json::json!(true));
            if clear_succeeds {
                assert_eq!(error.payload["clipboardEmptied"], serde_json::json!(true));
            } else {
                assert!(!error.payload.contains_key("clipboardEmptied"));
            }
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::thread;
    use std::time::Duration;

    use serde_json::{Value, json};
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, IsClipboardFormatAvailable,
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
                ProviderError::unavailable(format!(
                    "Clipboard owner window creation failed: {err}"
                ))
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

    // None means Win32 has no Unicode text format. A present format can contain an empty string.
    fn text_payload(text: Option<&[u16]>, max_chars: usize, include_text: bool) -> JsonObject {
        let units = text.unwrap_or_default();
        let length = units.iter().position(|&unit| unit == 0).unwrap_or(units.len());
        let mut clipboard = JsonObject::new();
        clipboard.insert("type".to_string(), json!("text"));
        clipboard.insert("textAvailable".to_string(), json!(text.is_some()));
        clipboard.insert("length".to_string(), json!(length));
        if include_text {
            let prefix = truncate_utf16_units(&units[..length], max_chars.min(200_000));
            clipboard.insert("returnedLength".to_string(), json!(prefix.len()));
            clipboard.insert("truncated".to_string(), json!(prefix.len() < length));
            clipboard.insert("text".to_string(), json!(String::from_utf16_lossy(prefix)));
        }
        clipboard_payload(clipboard)
    }

    /// Samples only the window station's version. No OpenClipboard, rendering,
    /// text read or mutation is performed. A zero version is unavailable.
    pub fn clipboard_sequence_number() -> Result<u32, ProviderError> {
        super::checked_sequence_number(unsafe { GetClipboardSequenceNumber() })
    }

    pub fn clipboard_get(max_chars: usize, include_text: bool) -> Result<JsonObject, ProviderError> {
        let _guard = ClipboardGuard::open_with_retry(None)?;

        if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) }.is_err() {
            let payload = text_payload(None, max_chars, include_text);
            return Ok(with_sequence_number(payload, unsafe { GetClipboardSequenceNumber() }));
        }

        let handle = unsafe { GetClipboardData(CF_UNICODETEXT) }
            .map_err(|err| ProviderError::unavailable(format!("GetClipboardData failed: {err}")))?;
        let hglobal = HGLOBAL(handle.0);
        let lock = GlobalLockGuard::lock(hglobal)?;
        let byte_size = unsafe { GlobalSize(hglobal) };
        let max_units = byte_size / 2;
        let units = if max_units == 0 {
            &[][..]
        } else {
            unsafe { std::slice::from_raw_parts(lock.ptr.cast::<u16>(), max_units) }
        };
        let payload = text_payload(Some(units), max_chars, include_text);
        drop(lock);
        Ok(with_sequence_number(payload, unsafe { GetClipboardSequenceNumber() }))
    }

    fn with_sequence_number(mut payload: JsonObject, sequence: u32) -> JsonObject {
        payload.get_mut("clipboard").and_then(Value::as_object_mut).unwrap()
            .insert("sequenceNumber".into(), json!((sequence != 0).then_some(sequence)));
        payload
    }

    pub fn clipboard_set(text: &str, expected_sequence: Option<u32>) -> Result<JsonObject, ProviderError> {
        let units: Vec<u16> = text.encode_utf16().collect();
        let byte_size = units
            .len()
            .checked_add(1)
            .and_then(|unit_count| unit_count.checked_mul(2))
            .ok_or_else(|| ProviderError::unavailable("clipboard text is too large"))?;

        let mut observed_sequence = None;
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
                observed_sequence = super::guarded_empty_then_set(
                    memory,
                    expected_sequence,
                    || unsafe { GetClipboardSequenceNumber() },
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
                )?;
                Ok(())
            },
        )?;

        let mut out = JsonObject::new();
        out.insert("type".to_string(), json!("text"));
        out.insert("length".to_string(), json!(units.len()));
        if let Some(expected) = expected_sequence {
            out.insert("expectedSequenceNumber".into(), json!(expected));
            out.insert("observedSequenceNumber".into(), json!(observed_sequence));
            out.insert("sequenceMatched".into(), json!(true));
        }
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

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn text_payload_counts_without_exposing_text_and_preserves_surrogate_pairs() {
            let units = [65, 0xD83D, 0xDE00, 66, 0, 67];
            let metadata = text_payload(Some(&units), 0, false);
            assert_eq!(metadata["clipboard"]["length"], 4);
            assert_eq!(metadata["clipboard"]["textAvailable"], true);
            for key in ["text", "returnedLength", "truncated"] {
                assert!(metadata["clipboard"].get(key).is_none());
            }
            for (limit, expected) in [(0, ""), (2, "A"), (3, "A😀"), (4, "A😀B"), (10, "A😀B")] {
                let payload = text_payload(Some(&units), limit, true);
                assert_eq!(payload["clipboard"]["length"], 4);
                assert_eq!(payload["clipboard"]["returnedLength"], expected.encode_utf16().count());
                assert_eq!(payload["clipboard"]["truncated"], limit < 4);
                assert_eq!(payload["clipboard"]["text"], expected);
            }
        }

        #[test]
        fn text_payload_distinguishes_missing_format_from_empty_text() {
            for (units, available) in [(None, false), (Some(&[][..]), true), (Some(&[0, 65][..]), true)] {
                let metadata = text_payload(units, 10, false);
                assert_eq!(metadata["clipboard"], json!({"type":"text", "length":0, "textAvailable":available}));
                let empty = text_payload(units, 10, true);
                assert_eq!(empty["clipboard"]["textAvailable"], available);
                assert_eq!(empty["clipboard"]["length"], 0);
                assert_eq!(empty["clipboard"]["returnedLength"], 0);
                assert_eq!(empty["clipboard"]["truncated"], false);
                assert_eq!(empty["clipboard"]["text"], "");
            }
        }

        #[test]
        fn text_payload_handles_unterminated_buffers_with_a_hard_text_limit() {
            let units = vec![65; 200_001];
            let payload = text_payload(Some(&units), usize::MAX, true);
            assert_eq!(payload["clipboard"]["length"], 200_001);
            assert_eq!(payload["clipboard"]["returnedLength"], 200_000);
            assert_eq!(payload["clipboard"]["truncated"], true);
            assert_eq!(payload["clipboard"]["text"].as_str().unwrap().len(), 200_000);
        }

        #[test]
        fn clipboard_sequence_metadata_covers_text_empty_and_missing_formats() {
            for text in [None, Some(&[][..]), Some(&[65, 0][..])] {
                for sequence in [0, 1, u32::MAX] {
                    let payload = with_sequence_number(text_payload(text, 10, false), sequence);
                    assert_eq!(payload["clipboard"]["sequenceNumber"], json!((sequence != 0).then_some(sequence)));
                    assert_eq!(payload["clipboard"]["textAvailable"], json!(text.is_some()));
                    assert!(payload["clipboard"].get("text").is_none());
                }
            }
        }
    }
}

#[cfg(windows)]
pub use imp::{clipboard_get, clipboard_sequence_number, clipboard_set};

#[cfg(not(windows))]
pub fn clipboard_sequence_number() -> Result<u32, crate::providers::ProviderError> {
    let mut error = crate::providers::ProviderError::unavailable(
        "Win32 clipboard sequence provider is only available on Windows.",
    );
    error.payload.insert("observedSequenceNumber".into(), serde_json::Value::Null);
    error.payload.insert("sequenceObservation".into(), serde_json::json!("unavailable"));
    Err(error)
}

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
    _expected_sequence: Option<u32>,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "Win32 clipboard provider is only available on Windows.",
    ))
}
