#[cfg(windows)]
mod imp {
    use serde_json::json;
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
        KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MOUSEEVENTF_LEFTDOWN,
        MOUSEEVENTF_LEFTUP, MOUSEINPUT, SendInput, VIRTUAL_KEY, VK_BACK, VK_DELETE, VK_DOWN,
        VK_END, VK_ESCAPE, VK_HOME, VK_INSERT, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT,
        VK_SPACE, VK_TAB, VK_UP,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, SetCursorPos};

    use crate::providers::ProviderError;
    use crate::types::JsonObject;

    fn cursor_pos() -> Option<POINT> {
        let mut pt = POINT::default();
        unsafe { GetCursorPos(&mut pt) }.ok().map(|()| pt)
    }

    fn pointer_payload(
        action: &str,
        x: i32,
        y: i32,
        before: POINT,
        after: POINT,
        clicked: bool,
    ) -> JsonObject {
        let mut out = JsonObject::new();
        out.insert("ok".to_string(), json!(true));
        out.insert("provider".to_string(), json!("windows-rust"));
        out.insert("mode".to_string(), json!("rust-win32"));
        out.insert("action".to_string(), json!(action));
        out.insert("x".to_string(), json!(x));
        out.insert("y".to_string(), json!(y));
        out.insert("from".to_string(), json!({ "x": before.x, "y": before.y }));
        out.insert("position".to_string(), json!({ "x": after.x, "y": after.y }));
        out.insert(
            "pointerMoved".to_string(),
            json!(before.x != after.x || before.y != after.y),
        );
        out.insert("pointerClicked".to_string(), json!(clicked));
        out.insert("foregroundChanged".to_string(), json!(false));
        out.insert("keyboardInput".to_string(), json!(false));
        out
    }

    fn pointer_error(code: &str, message: &str, action: &str, x: i32, y: i32) -> ProviderError {
        let mut payload = JsonObject::new();
        payload.insert("ok".to_string(), json!(false));
        payload.insert("provider".to_string(), json!("windows-rust"));
        payload.insert("mode".to_string(), json!("rust-win32"));
        payload.insert("code".to_string(), json!(code));
        payload.insert("message".to_string(), json!(message));
        payload.insert("action".to_string(), json!(action));
        payload.insert("x".to_string(), json!(x));
        payload.insert("y".to_string(), json!(y));
        payload.insert("pointerMoved".to_string(), json!(false));
        payload.insert("pointerClicked".to_string(), json!(false));
        payload.insert("foregroundChanged".to_string(), json!(false));
        payload.insert("keyboardInput".to_string(), json!(false));
        ProviderError::new(code, message, payload)
    }

    pub fn pointer_move(x: i32, y: i32) -> Result<JsonObject, ProviderError> {
        let before = cursor_pos();
        if unsafe { SetCursorPos(x, y) }.is_err() {
            return Err(pointer_error(
                "permission_boundary",
                "Windows rejected pointer movement.",
                "move",
                x,
                y,
            ));
        }
        let after = cursor_pos()
            .ok_or_else(|| ProviderError::unavailable("GetCursorPos failed after SetCursorPos"))?;
        Ok(pointer_payload("move", x, y, before.unwrap_or(after), after, false))
    }

    pub fn pointer_click(x: i32, y: i32) -> Result<JsonObject, ProviderError> {
        let before = cursor_pos().unwrap_or(POINT { x, y });
        if unsafe { SetCursorPos(x, y) }.is_err() {
            return Err(pointer_error(
                "permission_boundary",
                "Windows rejected pointer movement.",
                "click",
                x,
                y,
            ));
        }
        let inputs = [
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dwFlags: MOUSEEVENTF_LEFTDOWN,
                        ..Default::default()
                    },
                },
            },
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dwFlags: MOUSEEVENTF_LEFTUP,
                        ..Default::default()
                    },
                },
            },
        ];
        let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
        if sent as usize != inputs.len() {
            return Err(pointer_error(
                "permission_boundary",
                "Windows rejected pointer click input.",
                "click",
                x,
                y,
            ));
        }
        let after = cursor_pos()
            .ok_or_else(|| ProviderError::unavailable("GetCursorPos failed after pointer click"))?;
        Ok(pointer_payload("click", x, y, before, after, true))
    }

    fn key_spec(key: &str) -> Option<(VIRTUAL_KEY, bool)> {
        match key.trim().to_ascii_lowercase().as_str() {
            "enter" | "return" => Some((VK_RETURN, false)),
            "escape" | "esc" => Some((VK_ESCAPE, false)),
            "tab" => Some((VK_TAB, false)),
            "backspace" | "bksp" => Some((VK_BACK, false)),
            "delete" | "del" => Some((VK_DELETE, true)),
            "insert" | "ins" => Some((VK_INSERT, true)),
            "home" => Some((VK_HOME, true)),
            "end" => Some((VK_END, true)),
            "pageup" | "page-up" => Some((VK_PRIOR, true)),
            "pagedown" | "page-down" => Some((VK_NEXT, true)),
            "arrowup" | "up" => Some((VK_UP, true)),
            "arrowdown" | "down" => Some((VK_DOWN, true)),
            "arrowleft" | "left" => Some((VK_LEFT, true)),
            "arrowright" | "right" => Some((VK_RIGHT, true)),
            "space" => Some((VK_SPACE, false)),
            _ => None,
        }
    }

    fn push_vk(inputs: &mut Vec<INPUT>, vk: VIRTUAL_KEY, extended: bool) {
        let base = if extended {
            KEYEVENTF_EXTENDEDKEY
        } else {
            KEYBD_EVENT_FLAGS(0)
        };
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    dwFlags: base,
                    ..Default::default()
                },
            },
        });
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    dwFlags: base | KEYEVENTF_KEYUP,
                    ..Default::default()
                },
            },
        });
    }

    fn push_unicode(inputs: &mut Vec<INPUT>, unit: u16) {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wScan: unit,
                    dwFlags: KEYEVENTF_UNICODE,
                    ..Default::default()
                },
            },
        });
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wScan: unit,
                    dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                    ..Default::default()
                },
            },
        });
    }

    fn send_inputs(inputs: &[INPUT]) -> bool {
        if inputs.is_empty() {
            return true;
        }
        let sent = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
        sent as usize == inputs.len()
    }

    fn keyboard_payload(action: &str, text_len: Option<usize>, key: Option<&str>) -> JsonObject {
        let mut out = JsonObject::new();
        out.insert("ok".to_string(), json!(true));
        out.insert("provider".to_string(), json!("windows-rust"));
        out.insert("mode".to_string(), json!("rust-win32"));
        out.insert("action".to_string(), json!(action));
        out.insert("keyboardInput".to_string(), json!(true));
        out.insert("pointerMoved".to_string(), json!(false));
        out.insert("foregroundChanged".to_string(), json!(false));
        if let Some(len) = text_len {
            out.insert("textLength".to_string(), json!(len));
        }
        if let Some(k) = key {
            out.insert("key".to_string(), json!(k));
        }
        out
    }

    fn keyboard_error(
        code: &str,
        message: &str,
        action: &str,
        text_len: Option<usize>,
        key: Option<&str>,
    ) -> ProviderError {
        let mut payload = JsonObject::new();
        payload.insert("ok".to_string(), json!(false));
        payload.insert("provider".to_string(), json!("windows-rust"));
        payload.insert("mode".to_string(), json!("rust-win32"));
        payload.insert("code".to_string(), json!(code));
        payload.insert("message".to_string(), json!(message));
        payload.insert("action".to_string(), json!(action));
        payload.insert("keyboardInput".to_string(), json!(false));
        payload.insert("pointerMoved".to_string(), json!(false));
        payload.insert("foregroundChanged".to_string(), json!(false));
        if let Some(len) = text_len {
            payload.insert("textLength".to_string(), json!(len));
        }
        if let Some(k) = key {
            payload.insert("key".to_string(), json!(k));
        }
        ProviderError::new(code, message, payload)
    }

    pub fn keyboard_type(text: &str) -> Result<JsonObject, ProviderError> {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        let mut inputs = Vec::new();
        for unit in normalized.encode_utf16() {
            if unit == b'\n' as u16 {
                push_vk(&mut inputs, VK_RETURN, false);
            } else {
                push_unicode(&mut inputs, unit);
            }
        }
        if !send_inputs(&inputs) {
            return Err(keyboard_error(
                "permission_boundary",
                "Windows rejected keyboard input.",
                "type",
                Some(text.len()),
                None,
            ));
        }
        Ok(keyboard_payload("type", Some(text.len()), None))
    }

    pub fn keyboard_key(key: &str) -> Result<JsonObject, ProviderError> {
        if let Some((vk, extended)) = key_spec(key) {
            let mut inputs = Vec::new();
            push_vk(&mut inputs, vk, extended);
            if !send_inputs(&inputs) {
                return Err(keyboard_error(
                    "permission_boundary",
                    "Windows rejected keyboard key input.",
                    "key",
                    None,
                    Some(key),
                ));
            }
            return Ok(keyboard_payload("key", None, Some(key)));
        }
        if key.chars().count() == 1 {
            let mut inputs = Vec::new();
            for unit in key.encode_utf16() {
                push_unicode(&mut inputs, unit);
            }
            if !send_inputs(&inputs) {
                return Err(keyboard_error(
                    "permission_boundary",
                    "Windows rejected keyboard key input.",
                    "key",
                    None,
                    Some(key),
                ));
            }
            return Ok(keyboard_payload("key", None, Some(key)));
        }
        Err(keyboard_error(
            "validation_failed",
            "input.key received an unsupported key.",
            "key",
            None,
            Some(key),
        ))
    }
}

#[cfg(windows)]
pub use imp::{keyboard_key, keyboard_type, pointer_click, pointer_move};

#[cfg(not(windows))]
pub fn pointer_move(
    _x: i32,
    _y: i32,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "Win32 pointer provider is only available on Windows.",
    ))
}

#[cfg(not(windows))]
pub fn pointer_click(
    _x: i32,
    _y: i32,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "Win32 pointer provider is only available on Windows.",
    ))
}

#[cfg(not(windows))]
pub fn keyboard_type(
    _text: &str,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "Win32 keyboard provider is only available on Windows.",
    ))
}

#[cfg(not(windows))]
pub fn keyboard_key(
    _key: &str,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "Win32 keyboard provider is only available on Windows.",
    ))
}
