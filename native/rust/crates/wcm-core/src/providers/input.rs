pub(crate) enum KeyboardAction<'a> {
    Type(&'a str),
    Key(&'a str),
    Hotkey(Vec<super::bg_input::VirtualKeySpec>),
}

pub(crate) fn validate_hotkey(keys: &[String]) -> Result<Vec<super::bg_input::VirtualKeySpec>, String> {
    if !(2..=5).contains(&keys.len()) {
        return Err("Intrusive hotkey requires 2 to 5 keys: modifiers followed by one non-modifier.".into());
    }
    let mut specs = Vec::with_capacity(keys.len());
    let mut families = Vec::new();
    for (index, key) in keys.iter().enumerate() {
        let spec = super::bg_input::parse_virtual_key(key)
            .ok_or_else(|| format!("Intrusive hotkey key {} is unsupported.", index + 1))?;
        if specs.iter().any(|prior: &super::bg_input::VirtualKeySpec| prior.vk == spec.vk) {
            return Err("Intrusive hotkey must not repeat a virtual key.".into());
        }
        if spec.is_modifier != (index + 1 < keys.len()) {
            return Err("Intrusive hotkey requires modifiers first and exactly one non-modifier last.".into());
        }
        if spec.is_modifier {
            let family = match spec.vk {
                0x10 | 0xA0 | 0xA1 => "shift",
                0x11 | 0xA2 | 0xA3 => "control",
                0x12 | 0xA4 | 0xA5 => "alt",
                0x5B | 0x5C => "windows",
                _ => return Err("Intrusive hotkey contains an unsupported modifier.".into()),
            };
            if families.contains(&family) {
                return Err("Intrusive hotkey must not repeat a modifier family, including left/right aliases.".into());
            }
            families.push(family);
        }
        specs.push(spec);
    }
    Ok(specs)
}

#[cfg(windows)]
mod imp {
    use serde_json::{Value, json};
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
        KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MOUSEEVENTF_LEFTDOWN,
        MOUSEEVENTF_LEFTUP, MOUSEINPUT, GetAsyncKeyState, SendInput, VIRTUAL_KEY, VK_BACK, VK_DELETE, VK_DOWN,
        VK_END, VK_ESCAPE, VK_HOME, VK_INSERT, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT,
        VK_SPACE, VK_TAB, VK_UP,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GA_ROOT, GetAncestor, GetCursorPos, SetCursorPos, SetPhysicalCursorPos, WindowFromPhysicalPoint,
    };

    use super::KeyboardAction;
    use crate::providers::{ProviderError, hash_handle, window};
    use crate::providers::action_evidence::DispatchProgress;
    use crate::types::JsonObject;

    fn cursor_pos() -> Option<POINT> {
        let mut pt = POINT::default();
        unsafe { GetCursorPos(&mut pt) }.ok().map(|()| pt)
    }

    fn set_cursor(x: i32, y: i32) -> bool {
        unsafe { SetCursorPos(x, y) }.is_ok()
    }

    fn send_inputs(inputs: &[INPUT]) -> usize {
        unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) as usize }
    }

    fn input_action(
        route: &str,
        mut payload: JsonObject,
        operation: impl FnOnce(&mut DispatchProgress, &mut JsonObject) -> Result<(), ProviderError>,
    ) -> Result<JsonObject, ProviderError> {
        let mut progress = DispatchProgress::default();
        let result = operation(&mut progress, &mut payload);
        progress.attach(&mut payload, result.is_ok(), "none");
        payload.insert("ok".into(), json!(result.is_ok()));
        payload.insert("provider".into(), json!("windows-rust"));
        payload.insert("mode".into(), json!("rust-win32"));
        payload.insert("route".into(), json!(route));
        payload.insert("foregroundChanged".into(), Value::Null);
        if let Err(mut error) = result {
            payload.insert("code".into(), json!(error.code));
            payload.insert("message".into(), json!(error.message));
            error.payload.extend(payload);
            return Err(error);
        }
        Ok(payload)
    }

    // One SendInput call is one primitive. Its count measures events, not characters or clicks.
    fn dispatch_batch(
        progress: &mut DispatchProgress,
        payload: &mut JsonObject,
        inputs: &[INPUT],
        send: impl FnOnce(&[INPUT]) -> usize,
    ) -> Result<(), ProviderError> {
        if inputs.is_empty() {
            return Ok(());
        }
        progress.call("SendInput", true, || {
            let sent = send(inputs);
            payload.insert("inputEventsRequested".into(), json!(inputs.len()));
            payload.insert("inputEventsInserted".into(), json!(sent));
            if inputs[0].r#type == INPUT_MOUSE {
                payload.insert("pointerClicked".into(), match sent {
                    0 => json!(false),
                    n if n == inputs.len() => json!(true),
                    _ => Value::Null,
                });
            } else {
                payload.insert("keyboardInput".into(), json!(sent > 0));
            }
            if sent == inputs.len() {
                return Ok(());
            }
            let mut evidence = JsonObject::new();
            if sent == 0 {
                evidence.insert("dispatched".into(), json!(false));
            }
            Err(ProviderError::new(
                "permission_boundary",
                format!("Windows inserted {sent} of {} requested input events.", inputs.len()),
                evidence,
            ))
        })
    }

    fn top_level_at(point: POINT) -> isize {
        let hit = unsafe { WindowFromPhysicalPoint(point) };
        if hit.0.is_null() {
            return 0;
        }
        // Include child controls, but not a separate popup owned by the requested window.
        window::hwnd_raw(unsafe { GetAncestor(hit, GA_ROOT) })
    }

    enum PointerAction<'a> {
        Move,
        Click,
        WindowClick(&'a str),
    }

    fn pointer_action(
        x: i32,
        y: i32,
        action: PointerAction<'_>,
        mut read: impl FnMut() -> Option<POINT>,
        set: impl FnOnce(i32, i32) -> bool,
        send: impl FnOnce(&[INPUT]) -> usize,
        mut window_at: impl FnMut(POINT) -> isize,
    ) -> Result<JsonObject, ProviderError> {
        let before = read();
        let click = !matches!(action, PointerAction::Move);
        let move_primitive = if matches!(action, PointerAction::WindowClick(_)) { "SetPhysicalCursorPos" } else { "SetCursorPos" };
        let point = |pt: POINT| json!({"x": pt.x, "y": pt.y});
        let route = if click { "win32-intrusive-sendinput" } else { "win32-intrusive-setcursorpos" };
        let mut data = JsonObject::new();
        data.insert("action".into(), json!(if click { "click" } else { "move" }));
        data.insert("x".into(), json!(x));
        data.insert("y".into(), json!(y));
        data.insert("from".into(), json!(before.map(point)));
        data.insert("pointerClicked".into(), json!(false));
        data.insert("pointerMoved".into(), json!(false));
        data.insert("keyboardInput".into(), json!(false));
        input_action(route, data, |progress, payload| {
            let mut check_window = |payload: &mut JsonObject, phase: &str| {
                let PointerAction::WindowClick(expected) = action else { return Ok(()) };
                let hwnd = window_at(POINT { x, y });
                let matched = (hwnd != 0).then(|| hash_handle(hwnd).eq_ignore_ascii_case(expected));
                payload.insert("pointerWindowCheckPhase".into(), json!(phase));
                payload.insert("pointerWindowMatched".into(), json!(matched));
                if matched == Some(true) {
                    payload.insert("windowHandleHash".into(), json!(expected));
                    return Ok(());
                }
                let (code, reason) = if matched.is_none() {
                    ("provider_unavailable", "pointer_window_unavailable")
                } else {
                    ("stale_target", "pointer_window_mismatch")
                };
                payload.insert("degradedReason".into(), json!(reason));
                Err(ProviderError::new(
                    code, "Cannot confirm the requested window at the screen point. No click was sent.", JsonObject::new(),
                ))
            };
            check_window(payload, "before_move")?;
            progress.call(move_primitive, false, || {
                if set(x, y) {
                    Ok(())
                } else {
                    Err(ProviderError::new("permission_boundary", "Windows rejected pointer movement.", JsonObject::new()))
                }
            })?;
            if !click {
                progress.mark_message_sequence_completed();
            }
            let mut sample = |payload: &mut JsonObject| {
                let after = read();
                payload.insert("position".into(), json!(after.map(point)));
                let moved = before.zip(after).map(|(a, b)| a.x != b.x || a.y != b.y);
                payload.insert("pointerMoved".into(), json!(moved));
                after
            };
            // Movement can succeed with a clipped position. Never click that other point.
            let position = sample(payload)
                .ok_or_else(|| ProviderError::unavailable("Could not read the cursor position after movement."))?;
            if position.x != x || position.y != y {
                return Err(ProviderError::new(
                    "verification_failed", "Cursor position did not match the requested screen point.", JsonObject::new(),
                ));
            }
            if !click {
                return Ok(());
            }
            let inputs = [MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP].map(|dw_flags| INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT { dwFlags: dw_flags, ..Default::default() },
                },
            });
            // Hover can expose another window even when the cursor position matches.
            check_window(payload, "before_click")?;
            dispatch_batch(progress, payload, &inputs, send)?;
            // A failed readback does not undo the two accepted events.
            progress.mark_message_sequence_completed();
            sample(payload).ok_or_else(|| ProviderError::unavailable("Could not read the cursor position after the click."))?;
            Ok(())
        })
    }

    pub fn pointer_move(x: i32, y: i32) -> Result<JsonObject, ProviderError> {
        pointer_action(x, y, PointerAction::Move, cursor_pos, set_cursor, send_inputs, top_level_at)
    }

    pub fn pointer_click(x: i32, y: i32) -> Result<JsonObject, ProviderError> {
        pointer_action(x, y, PointerAction::Click, cursor_pos, set_cursor, send_inputs, top_level_at)
    }

    pub(crate) fn pointer_click_bound(x: i32, y: i32, expected: &str) -> Result<JsonObject, ProviderError> {
        // Use the same physical pixel space for hit testing, movement and readback in embedded hosts.
        pointer_action(
            x, y, PointerAction::WindowClick(expected),
            || window::cursor_pos().map(|(x, y)| POINT { x, y }),
            |x, y| unsafe { SetPhysicalCursorPos(x, y) }.is_ok(),
            send_inputs, top_level_at,
        )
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

    fn hotkey_inputs(keys: &[super::super::bg_input::VirtualKeySpec], release_only: bool) -> Vec<INPUT> {
        let event = |key: &super::super::bg_input::VirtualKeySpec, up| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(key.vk),
                    dwFlags: (if key.extended { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) })
                        | (if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) }),
                    ..Default::default()
                },
            },
        };
        let mut inputs = Vec::with_capacity(keys.len() * if release_only { 1 } else { 2 });
        if !release_only {
            inputs.extend(keys.iter().map(|key| event(key, false)));
        }
        inputs.extend(keys.iter().rev().map(|key| event(key, true)));
        inputs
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

    fn keyboard_action(
        action: KeyboardAction<'_>,
        expected_window: Option<&str>,
        foreground: impl FnOnce() -> isize,
        send: impl FnMut(&[INPUT]) -> usize,
    ) -> Result<JsonObject, ProviderError> {
        keyboard_action_with_state(action, expected_window, foreground,
            |vk| (unsafe { GetAsyncKeyState(i32::from(vk)) }) < 0, send)
    }

    fn keyboard_action_with_state(
        action: KeyboardAction<'_>,
        expected_window: Option<&str>,
        foreground: impl FnOnce() -> isize,
        mut key_down: impl FnMut(u16) -> bool,
        mut send: impl FnMut(&[INPUT]) -> usize,
    ) -> Result<JsonObject, ProviderError> {
        let mut data = JsonObject::new();
        data.insert("keyboardInput".into(), json!(false));
        data.insert("pointerMoved".into(), json!(false));
        input_action("win32-intrusive-sendinput", data, |progress, payload| {
            let mut inputs = Vec::new();
            let mut hotkey = None;
            match action {
                KeyboardAction::Type(text) => {
                    payload.insert("action".into(), json!("type"));
                    payload.insert("textLength".into(), json!(text.len()));
                    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
                    for unit in normalized.encode_utf16() {
                        if unit == b'\n' as u16 {
                            push_vk(&mut inputs, VK_RETURN, false);
                        } else {
                            push_unicode(&mut inputs, unit);
                        }
                    }
                }
                KeyboardAction::Key(key) => {
                    payload.insert("action".into(), json!("key"));
                    payload.insert("key".into(), json!(key));
                    if let Some((vk, extended)) = key_spec(key) {
                        push_vk(&mut inputs, vk, extended);
                    } else if key.chars().count() == 1 {
                        for unit in key.encode_utf16() {
                            push_unicode(&mut inputs, unit);
                        }
                    } else {
                        return Err(ProviderError::new(
                            "validation_failed", "input.key received an unsupported key.", JsonObject::new(),
                        ));
                    }
                }
                KeyboardAction::Hotkey(keys) => {
                    payload.insert("action".into(), json!("hotkey"));
                    payload.insert("hotkeyKeyCount".into(), json!(keys.len()));
                    payload.insert("inputStateVerified".into(), json!(false));
                    payload.insert("cleanupAttempted".into(), json!(false));
                    payload.insert("cleanupPrimitiveAttempts".into(), json!(0));
                    payload.insert("cleanupPrimitiveAcknowledgements".into(), json!(0));
                    payload.insert("cleanupInputEventsRequested".into(), json!(0));
                    payload.insert("cleanupInputEventsInserted".into(), json!(0));
                    payload.insert("cleanupDispatchAcknowledged".into(), Value::Null);
                    payload.insert("pendingReleaseCount".into(), json!(0));
                    inputs = hotkey_inputs(&keys, false);
                    hotkey = Some(keys);
                }
            }
            if let Some(keys) = &hotkey {
                // This is a non-atomic sample, not a claim that global keyboard state is known.
                let mut sampled = vec![0x10, 0x11, 0x12, 0x5B, 0x5C, 0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5];
                for key in keys {
                    if !sampled.contains(&key.vk) { sampled.push(key.vk); }
                }
                let held = sampled.iter().filter(|&&vk| key_down(vk)).count();
                payload.insert("keyStateSampledCount".into(), json!(sampled.len()));
                payload.insert("keysObservedDown".into(), json!(held));
                if held > 0 {
                    payload.insert("degradedReason".into(), json!("keyboard_keys_observed_down"));
                    return Err(ProviderError::new("permission_boundary",
                        "A requested key or modifier was sampled as held. No hotkey was sent; release keys and inspect keyboard state before retrying.",
                        JsonObject::new()));
                }
            }
            // Sample after preparing the batch. SendInput cannot bind to a window or control.
            if let Some(expected) = expected_window {
                let hwnd = foreground();
                let matched = (hwnd != 0).then(|| hash_handle(hwnd).eq_ignore_ascii_case(expected));
                payload.insert("keyboardForegroundMatched".into(), json!(matched));
                if matched != Some(true) {
                    let (code, reason) = if matched.is_none() {
                        ("provider_unavailable", "keyboard_foreground_unavailable")
                    } else {
                        ("stale_target", "keyboard_foreground_mismatch")
                    };
                    payload.insert("degradedReason".into(), json!(reason));
                    return Err(ProviderError::new(
                        code, "Cannot confirm the requested foreground window. No keys were sent.", JsonObject::new(),
                    ));
                }
                payload.insert("windowHandleHash".into(), json!(expected));
            }
            let result = dispatch_batch(progress, payload, &inputs, |batch| send(batch));
            if let Some(keys) = hotkey {
                let inserted = payload.get("inputEventsInserted").and_then(Value::as_u64).unwrap_or(0);
                if result.is_err() && inserted > 0 {
                    // A count does not identify an inserted prefix. Release every requested key once.
                    let releases = hotkey_inputs(&keys, true);
                    payload.insert("cleanupAttempted".into(), json!(true));
                    payload.insert("cleanupPrimitiveAttempts".into(), json!(1));
                    payload.insert("cleanupInputEventsRequested".into(), json!(releases.len()));
                    let cleanup = progress.call("SendInput.release", true, || {
                        let sent = send(&releases);
                        payload.insert("cleanupInputEventsInserted".into(), json!(sent));
                        if sent == releases.len() { return Ok(()); }
                        let mut evidence = JsonObject::new();
                        if sent == 0 { evidence.insert("dispatched".into(), json!(false)); }
                        Err(ProviderError::new("permission_boundary", "Hotkey release batch was not fully acknowledged.", evidence))
                    });
                    payload.insert("cleanupDispatchAcknowledged".into(), json!(cleanup.is_ok()));
                    payload.insert("cleanupPrimitiveAcknowledgements".into(), json!(usize::from(cleanup.is_ok())));
                    // Incomplete cleanup cannot identify which keys remain down.
                    payload.insert("pendingReleaseCount".into(), json!(if cleanup.is_ok() { 0 } else { keys.len() }));
                }
            }
            result
        })
    }

    pub(crate) fn keyboard_input(
        action: KeyboardAction<'_>,
        expected_window: Option<&str>,
    ) -> Result<JsonObject, ProviderError> {
        keyboard_action(action, expected_window, window::foreground_hwnd_raw, send_inputs)
    }

    pub fn keyboard_type(text: &str) -> Result<JsonObject, ProviderError> {
        keyboard_input(KeyboardAction::Type(text), None)
    }

    pub fn keyboard_key(key: &str) -> Result<JsonObject, ProviderError> {
        keyboard_input(KeyboardAction::Key(key), None)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn chord() -> Vec<super::super::super::bg_input::VirtualKeySpec> {
            super::super::validate_hotkey(&["Ctrl".into(), "Shift".into(), "Home".into()]).unwrap()
        }

        fn input_key(input: &INPUT) -> (u16, KEYBD_EVENT_FLAGS) {
            assert_eq!(input.r#type, INPUT_KEYBOARD);
            let key = unsafe { input.Anonymous.ki };
            (key.wVk.0, key.dwFlags)
        }

        #[test]
        fn intrusive_hotkey_orders_presses_and_reverse_releases_with_extended_flags() {
            for (tokens, expected) in [
                (vec!["Ctrl", "A"], vec![0x11, 0x41, 0x41, 0x11]),
                (vec!["Ctrl", "Shift", "S"], vec![0x11, 0x10, 0x53, 0x53, 0x10, 0x11]),
            ] {
                let keys = super::super::validate_hotkey(&tokens.into_iter().map(String::from).collect::<Vec<_>>()).unwrap();
                let observed: Vec<_> = hotkey_inputs(&keys, false).iter().map(input_key).collect();
                assert_eq!(observed.iter().map(|key| key.0).collect::<Vec<_>>(), expected);
                for (index, key) in observed.iter().enumerate() {
                    assert_eq!(key.1.contains(KEYEVENTF_KEYUP), index >= keys.len());
                }
            }
            let keys = chord();
            let inputs = hotkey_inputs(&keys, false);
            let observed: Vec<_> = inputs.iter().map(input_key).collect();
            assert_eq!(observed, vec![
                (0x11, KEYBD_EVENT_FLAGS(0)), (0x10, KEYBD_EVENT_FLAGS(0)),
                (0x24, KEYEVENTF_EXTENDEDKEY),
                (0x24, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP),
                (0x10, KEYEVENTF_KEYUP), (0x11, KEYEVENTF_KEYUP),
            ]);
            let release: Vec<_> = hotkey_inputs(&keys, true).iter().map(input_key).collect();
            assert_eq!(release, observed[3..]);
            let right = super::super::validate_hotkey(&["RCtrl".into(), "RAlt".into(), "Delete".into()]).unwrap();
            for input in hotkey_inputs(&right, false) {
                assert!(input_key(&input).1.contains(KEYEVENTF_EXTENDEDKEY));
            }
        }

        #[test]
        fn intrusive_hotkey_full_and_zero_insertions_do_not_run_cleanup() {
            for sent in [0, 6] {
                let mut calls = 0;
                let result = keyboard_action_with_state(KeyboardAction::Hotkey(chord()), None,
                    || unreachable!(), |_| false, |inputs| {
                        calls += 1;
                        assert_eq!(inputs.len(), 6);
                        sent
                    });
                assert_eq!(result.is_ok(), sent == 6);
                let payload = result.unwrap_or_else(|error| error.payload);
                assert_eq!(calls, 1);
                assert_eq!(payload["inputEventsRequested"], 6);
                assert_eq!(payload["inputEventsInserted"], sent);
                assert_eq!(payload["dispatched"], sent == 6);
                assert_eq!(payload["dispatchPrimitiveAttempts"], 1);
                assert_eq!(payload["cleanupAttempted"], false);
                assert_eq!(payload["cleanupInputEventsRequested"], 0);
                assert_eq!(payload["pendingReleaseCount"], 0);
                assert_eq!(payload["inputStateVerified"], false);
                assert_eq!(payload["verified"], false);
            }
        }

        #[test]
        fn intrusive_hotkey_partial_input_releases_the_whole_chord_without_hiding_failure() {
            for inserted in 1..6 {
                for released in [0, 2, 3] {
                    let mut calls = 0;
                    let error = keyboard_action_with_state(KeyboardAction::Hotkey(chord()), None,
                        || unreachable!(), |_| false, |inputs| {
                            calls += 1;
                            if calls == 1 {
                                assert_eq!(inputs.len(), 6);
                                inserted
                            } else {
                                assert_eq!(calls, 2);
                                let keys: Vec<_> = inputs.iter().map(input_key).collect();
                                assert_eq!(keys.iter().map(|key| key.0).collect::<Vec<_>>(), [0x24, 0x10, 0x11]);
                                assert!(keys.iter().all(|key| key.1.contains(KEYEVENTF_KEYUP)));
                                released
                            }
                        }).unwrap_err();
                    assert_eq!(calls, 2);
                    assert_eq!(error.code, "permission_boundary");
                    assert!(error.message.contains(&format!("{inserted} of 6")));
                    let payload = error.payload;
                    assert_eq!(payload["inputEventsRequested"], 6);
                    assert_eq!(payload["inputEventsInserted"], inserted);
                    assert_eq!(payload["dispatched"], Value::Null);
                    assert_eq!(payload["dispatchStage"], "partial_or_unconfirmed");
                    assert_eq!(payload["partialDispatchPossible"], true);
                    assert_eq!(payload["dispatchPrimitiveAttempts"], 2);
                    assert_eq!(payload["dispatchPrimitiveAcknowledgements"], usize::from(released == 3));
                    assert_eq!(payload["cleanupAttempted"], true);
                    assert_eq!(payload["cleanupPrimitiveAttempts"], 1);
                    assert_eq!(payload["cleanupPrimitiveAcknowledgements"], usize::from(released == 3));
                    assert_eq!(payload["cleanupInputEventsRequested"], 3);
                    assert_eq!(payload["cleanupInputEventsInserted"], released);
                    assert_eq!(payload["cleanupDispatchAcknowledged"], released == 3);
                    assert_eq!(payload["pendingReleaseCount"], if released == 3 { 0 } else { 3 });
                    assert_eq!(payload["inputStateVerified"], false);
                    assert_eq!(payload["verified"], false);
                }
            }
        }

        #[test]
        fn intrusive_hotkey_samples_all_modifiers_and_requested_keys_before_dispatch() {
            for held in [0x10, 0x11, 0x12, 0x5B, 0x5C, 0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0x24] {
                let mut sampled = Vec::new();
                let error = keyboard_action_with_state(KeyboardAction::Hotkey(chord()), Some("bound"),
                    || panic!("foreground sampled after a held-key rejection"),
                    |key| { sampled.push(key); key == held },
                    |_| panic!("unexpected SendInput")).unwrap_err();
                assert_eq!(sampled.len(), 12);
                assert!(sampled.contains(&held));
                assert_eq!(error.payload["keysObservedDown"], 1);
                assert_eq!(error.payload["keyStateSampledCount"], 12);
                assert_eq!(error.payload["dispatched"], false);
                assert_eq!(error.payload["dispatchPrimitiveAttempts"], 0);
                assert_eq!(error.payload["cleanupAttempted"], false);
                assert_eq!(error.payload["inputStateVerified"], false);
            }
        }

        #[test]
        fn intrusive_hotkey_checks_the_foreground_after_key_state_sampling() {
            let expected = hash_handle(42);
            for hwnd in [0, 43, 42] {
                let sampled = std::cell::Cell::new(0);
                let foreground_checked = std::cell::Cell::new(false);
                let result = keyboard_action_with_state(KeyboardAction::Hotkey(chord()), Some(&expected),
                    || {
                        assert_eq!(sampled.get(), 12);
                        foreground_checked.set(true);
                        hwnd
                    },
                    |_| { sampled.set(sampled.get() + 1); false },
                    |inputs| {
                        assert_eq!(hwnd, 42);
                        assert!(foreground_checked.get());
                        inputs.len()
                    });
                assert_eq!(result.is_ok(), hwnd == 42);
                let payload = result.unwrap_or_else(|error| error.payload);
                assert_eq!(payload["keyboardForegroundMatched"], if hwnd == 0 { Value::Null } else { json!(hwnd == 42) });
                assert_eq!(payload["dispatchPrimitiveAttempts"], usize::from(hwnd == 42));
            }
        }

        #[test]
        fn keyboard_counts_inserted_events_without_confirming_text_or_replaying() {
            for (sent, dispatched, stage) in [
                (0, json!(false), "not_dispatched"),
                (3, Value::Null, "partial_or_unconfirmed"),
                (8, json!(true), "acknowledged"),
            ] {
                let result = keyboard_action(KeyboardAction::Type("A\r\n😀"), None, || unreachable!(), |inputs| {
                    // One character, a normalized Return, and a UTF-16 surrogate pair.
                    assert_eq!(inputs.len(), 8);
                    sent
                });
                assert_eq!(result.is_ok(), sent == 8);
                let receipt = result.unwrap_or_else(|e| e.payload);
                assert_eq!(receipt["dispatched"], dispatched);
                assert_eq!(receipt["dispatchStage"], stage);
                assert_eq!(receipt["inputEventsRequested"], 8);
                assert_eq!(receipt["inputEventsInserted"], sent);
                assert_eq!(receipt["keyboardInput"], sent > 0);
                assert_eq!(receipt["dispatchPrimitiveAttempts"], 1);
                assert_eq!(receipt["dispatchPrimitiveAcknowledgements"], usize::from(sent == 8));
                assert_eq!(receipt["verified"], false);
                assert!(!serde_json::to_string(&receipt).unwrap().contains('😀'));
            }
            let key = keyboard_action(KeyboardAction::Key("Enter"), None, || unreachable!(), |_| 1).unwrap_err();
            assert_eq!(key.payload["inputEventsRequested"], 2);
            assert_eq!(key.payload["keyboardInput"], true);
            assert_eq!(key.payload["partialDispatchPossible"], true);
            let invalid = keyboard_action(
                KeyboardAction::Key("invalid"), Some("fixture"), || unreachable!(), |_| panic!("unexpected SendInput"),
            ).unwrap_err();
            assert_eq!(invalid.code, "validation_failed");
            assert_eq!(invalid.payload["dispatchStage"], "before_dispatch");
        }

        #[test]
        fn intrusive_keyboard_checks_foreground_after_validation_before_the_only_batch() {
            let expected = hash_handle(42).to_ascii_uppercase();
            for (hwnd, matched, code) in [(0, Value::Null, "provider_unavailable"), (43, json!(false), "stale_target")] {
                for action in [KeyboardAction::Type("sample"), KeyboardAction::Key("Enter")] {
                    let err = keyboard_action(action, Some(&expected), || hwnd, |_| panic!("unexpected SendInput")).unwrap_err();
                    assert_eq!(err.code, code);
                    assert_eq!(err.payload.get("keyboardForegroundMatched"), Some(&matched));
                    assert_eq!(err.payload["keyboardInput"], false);
                    assert_eq!(err.payload["dispatched"], false);
                    assert_eq!(err.payload["dispatchStage"], "before_dispatch");
                    assert_eq!(err.payload["dispatchPrimitiveAttempts"], 0);
                    assert_eq!(err.payload["fallbackAttempted"], false);
                    assert!(!err.payload.contains_key("inputEventsInserted"));
                }
            }
            for (sent, dispatched) in [(0, json!(false)), (1, Value::Null), (2, json!(true))] {
                for action in [KeyboardAction::Type("A"), KeyboardAction::Key("Enter")] {
                    let sampled = std::cell::Cell::new(false);
                    let result = keyboard_action(action, Some(&expected), || { sampled.set(true); 42 }, |inputs| {
                        assert!(sampled.get());
                        assert_eq!(inputs.len(), 2);
                        sent
                    });
                    assert_eq!(result.is_ok(), sent == 2);
                    let ev = result.unwrap_or_else(|e| e.payload);
                    assert_eq!(ev["keyboardForegroundMatched"], true);
                    assert_eq!(ev["windowHandleHash"], expected);
                    assert_eq!(ev["dispatchPrimitiveAttempts"], 1);
                    assert_eq!(ev["inputEventsInserted"], sent);
                    assert_eq!(ev["dispatched"], dispatched);
                    assert_eq!(ev["verified"], false);
                }
            }
        }

        const TARGET: POINT = POINT { x: -40, y: 10 };

        #[test]
        fn window_click_checks_the_point_before_movement_and_again_before_send() {
            let expected = hash_handle(42).to_ascii_uppercase();
            for (hits, code, matched) in [
                (vec![0], "provider_unavailable", Value::Null),
                (vec![43], "stale_target", json!(false)),
                (vec![42, 0], "provider_unavailable", Value::Null),
                (vec![42, 43], "stale_target", json!(false)),
                (vec![42, 42], "", json!(true)),
            ] {
                let moved = hits.len() == 2;
                let mut hits = hits.into_iter();
                let mut readings = [Some(POINT::default()), Some(TARGET), Some(TARGET)].into_iter();
                let calls = std::cell::RefCell::new(Vec::new());
                let result = pointer_action(
                    TARGET.x, TARGET.y, PointerAction::WindowClick(&expected),
                    || readings.next().unwrap(),
                    |x, y| {
                        assert_eq!((x, y), (TARGET.x, TARGET.y));
                        calls.borrow_mut().push("move");
                        true
                    },
                    |inputs| {
                        calls.borrow_mut().push("click");
                        assert_eq!(inputs.len(), 2);
                        2
                    },
                    |point| {
                        assert_eq!(point, TARGET);
                        calls.borrow_mut().push("hit");
                        hits.next().unwrap()
                    },
                );
                let clicked = code.is_empty();
                let ev = if clicked {
                    let ev = result.unwrap();
                    assert_eq!(calls.into_inner(), ["hit", "move", "hit", "click"]);
                    assert_eq!(ev["windowHandleHash"], expected);
                    assert_eq!(ev["inputEventsInserted"], 2);
                    assert_eq!(ev["dispatched"], true);
                    ev
                } else {
                    let err = result.unwrap_err();
                    assert_eq!(err.code, code);
                    assert!(!err.payload.contains_key("inputEventsInserted"));
                    if moved {
                        assert_eq!(calls.into_inner(), ["hit", "move", "hit"]);
                        assert_eq!(err.payload["lastDispatchPrimitive"], "SetPhysicalCursorPos");
                        assert_eq!(err.payload["dispatched"], Value::Null);
                    } else {
                        assert_eq!(calls.into_inner(), ["hit"]);
                        assert_eq!(err.payload["dispatched"], false);
                    }
                    err.payload
                };
                assert_eq!(ev.get("pointerWindowMatched"), Some(&matched));
                assert_eq!(ev["pointerWindowCheckPhase"], if moved { "before_click" } else { "before_move" });
                assert_eq!(ev["pointerMoved"], moved);
                assert_eq!(ev["pointerClicked"], clicked);
                assert_eq!(ev["dispatchPrimitiveAttempts"], usize::from(moved) + usize::from(clicked));
                assert_eq!(ev["partialDispatchPossible"], moved && !clicked);
                assert_eq!(ev["verified"], false);
            }
        }

        #[test]
        fn real_hit_test_rejects_an_unbound_point_without_moving_or_clicking() {
            // Read-only Win32 hit test; both input primitives are test doubles.
            let err = pointer_action(
                i32::MIN, i32::MIN, PointerAction::WindowClick("fixture-window"),
                || None, |_, _| panic!("unexpected move"), |_| panic!("unexpected click"), top_level_at,
            ).unwrap_err();
            assert_eq!(err.payload["pointerWindowCheckPhase"], "before_move");
            assert_eq!(err.payload["dispatchPrimitiveAttempts"], 0);
            assert_eq!(err.payload["pointerClicked"], false);
        }

        #[test]
        fn click_requires_a_matching_cursor_sample_before_the_button_batch() {
            for (set, position, code) in [
                (false, None, "permission_boundary"),
                (true, None, "provider_unavailable"),
                (true, Some(POINT { x: 0, y: 10 }), "verification_failed"),
            ] {
                let mut readings = [Some(POINT::default()), position].into_iter();
                let error = pointer_action(
                    TARGET.x, TARGET.y, PointerAction::Click,
                    || readings.next().unwrap(),
                    |x, y| { assert_eq!((x, y), (TARGET.x, TARGET.y)); set },
                    |_| panic!("unexpected button batch"),
                    |_| unreachable!(),
                ).unwrap_err();
                assert_eq!(error.code, code);
                assert_eq!(error.payload["pointerClicked"], false);
                assert_eq!(error.payload["lastDispatchPrimitive"], "SetCursorPos");
                assert_eq!(error.payload["partialDispatchPossible"], set);
                assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], usize::from(set));
                assert!(!error.payload.contains_key("inputEventsInserted"));
            }
        }

        #[test]
        fn click_counts_partial_events_and_preserves_dispatch_on_readback_failure() {
            for (sent, after, clicked) in [
                (0, None, json!(false)),
                (1, None, Value::Null),
                (2, None, json!(true)),
                (2, Some(TARGET), json!(true)),
            ] {
                let mut readings = [Some(POINT::default()), Some(TARGET), after].into_iter();
                let result = pointer_action(
                    TARGET.x, TARGET.y, PointerAction::Click, || readings.next().unwrap(), |_, _| true,
                    |inputs| { assert_eq!(inputs.len(), 2); sent },
                    |_| unreachable!(),
                );
                assert_eq!(result.is_ok(), sent == 2 && after.is_some());
                let receipt = result.unwrap_or_else(|e| e.payload);
                assert_eq!(receipt["dispatchPrimitiveAttempts"], 2);
                assert_eq!(receipt["inputEventsInserted"], sent);
                assert_eq!(receipt["pointerClicked"], clicked);
                assert_eq!(receipt["partialDispatchPossible"], sent < 2);
                assert_eq!(receipt["verified"], false);
                if sent == 2 {
                    assert_eq!(receipt["dispatched"], true);
                    assert_eq!(receipt["position"].is_null(), after.is_none());
                } else {
                    assert_eq!(receipt["dispatched"], Value::Null);
                    assert_eq!(receipt["pointerMoved"], true);
                }
            }
        }

        #[test]
        fn movement_acknowledgement_survives_missing_or_clipped_readback() {
            for position in [None, Some(POINT::default()), Some(TARGET)] {
                let mut readings = [None, position].into_iter();
                let result = pointer_action(
                    TARGET.x, TARGET.y, PointerAction::Move, || readings.next().unwrap(), |_, _| true,
                    |_| panic!("unexpected click"),
                    |_| unreachable!(),
                );
                assert_eq!(result.is_ok(), position == Some(TARGET));
                let receipt = result.unwrap_or_else(|e| e.payload);
                assert_eq!(receipt["dispatched"], true);
                assert_eq!(receipt["verified"], false);
                assert_eq!(receipt["pointerMoved"], Value::Null);
                assert_eq!(receipt["from"], Value::Null);
            }
        }
    }
}

#[cfg(windows)]
pub use imp::{keyboard_key, keyboard_type, pointer_click, pointer_move};

#[cfg(windows)]
pub(crate) use imp::{keyboard_input, pointer_click_bound};

#[cfg(not(windows))]
pub(crate) fn pointer_click_bound(
    x: i32,
    y: i32,
    _expected: &str,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    pointer_click(x, y)
}

#[cfg(not(windows))]
pub(crate) fn keyboard_input(
    action: KeyboardAction<'_>,
    _expected_window: Option<&str>,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    match action {
        KeyboardAction::Type(text) => keyboard_type(text),
        KeyboardAction::Key(key) => keyboard_key(key),
        KeyboardAction::Hotkey(_) => Err(crate::providers::ProviderError::unavailable(
            "Win32 keyboard provider is only available on Windows.",
        )),
    }
}

#[cfg(test)]
mod validation_tests {
    use super::validate_hotkey;

    #[test]
    fn intrusive_hotkey_validation_accepts_bounded_modifier_chords() {
        for keys in [vec!["Ctrl", "A"], vec!["Ctrl", "Shift", "S"],
            vec!["RCtrl", "RAlt", "Delete"], vec!["Ctrl", "Alt", "Shift", "Win", "F5"]] {
            let keys: Vec<String> = keys.into_iter().map(String::from).collect();
            assert_eq!(validate_hotkey(&keys).unwrap().len(), keys.len());
        }
    }

    #[test]
    fn intrusive_hotkey_validation_rejects_shape_unknown_keys_and_duplicate_families() {
        for keys in [vec![], vec!["A"], vec!["Ctrl", "Alt", "Shift", "Win", "A", "B"],
            vec!["Ctrl", "unknown"], vec!["Ctrl", ""], vec!["A", "Ctrl"], vec!["Ctrl", "Shift"],
            vec!["A", "B"], vec!["Ctrl", "A", "B"], vec!["Ctrl", "Ctrl", "A"],
            vec!["Ctrl", "RCtrl", "A"], vec!["Shift", "RShift", "A"],
            vec!["Alt", "RAlt", "A"], vec!["LWin", "RWin", "A"]] {
            let keys: Vec<String> = keys.into_iter().map(String::from).collect();
            assert!(validate_hotkey(&keys).is_err(), "{keys:?}");
        }
    }
}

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
