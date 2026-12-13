use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::types::JsonObject;

pub(crate) mod action_evidence;
pub mod bg_input;
pub(crate) mod capture_budget;
pub mod clipboard;
pub mod dom;
pub mod dpi;
pub mod input;
pub mod isolation;
pub(crate) mod isolated_desktop;
pub mod maa;
pub mod ocr;
pub mod screenshot;
#[cfg(windows)]
pub(crate) mod print_window_worker;
pub mod uia;
pub(crate) mod uia_events;
pub mod vision;
pub mod wgc;
pub mod window;
#[cfg(windows)]
mod winrt;

// Only a scroll with neither axis specified requests the default downward step.
pub(crate) fn default_scroll_delta_y(args: &JsonObject) -> i64 {
    if args.contains_key("deltaX") { 0 } else { -120 }
}

#[derive(Debug, Clone)]
pub struct ProviderError {
    pub code: String,
    pub message: String,
    pub payload: JsonObject,
}

impl ProviderError {
    pub fn new(code: impl Into<String>, message: impl Into<String>, payload: JsonObject) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            payload,
        }
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        let msg = message.into();
        let mut payload = JsonObject::new();
        payload.insert("ok".to_string(), json!(false));
        payload.insert("code".to_string(), json!("provider_unavailable"));
        payload.insert("message".to_string(), json!(msg));
        Self {
            code: "provider_unavailable".to_string(),
            message: msg,
            payload,
        }
    }
}

impl std::fmt::Display for ProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ProviderError {}

pub fn hash_text_16(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut out = String::with_capacity(16);
    for byte in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

pub fn hash_handle(hwnd_raw: isize) -> String {
    hash_text_16(&hwnd_raw.to_string())
}

pub fn bounds_object(left: i32, top: i32, right: i32, bottom: i32) -> JsonObject {
    let width = (right - left).max(0);
    let height = (bottom - top).max(0);
    let mut obj = JsonObject::new();
    obj.insert("left".to_string(), json!(left));
    obj.insert("top".to_string(), json!(top));
    obj.insert("width".to_string(), json!(width));
    obj.insert("height".to_string(), json!(height));
    obj
}

pub fn json_str<'a>(obj: &'a JsonObject, key: &str) -> Option<&'a str> {
    obj.get(key).and_then(Value::as_str)
}
