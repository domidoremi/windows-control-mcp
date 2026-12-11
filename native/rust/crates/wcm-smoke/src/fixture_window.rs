pub const INITIAL_BUTTON_NAME: &str = "Smoke Invoke";
pub const INVOKED_BUTTON_NAME: &str = "Smoke Invoked";
pub const INITIAL_MARKER_RGBA: [u8; 4] = [35, 105, 190, 255];
pub const INVOKED_MARKER_RGBA: [u8; 4] = [37, 151, 83, 255];

#[cfg(any(windows, test))]
const BUTTON_ID: usize = 1001;

#[cfg(any(windows, test))]
fn is_button_click(wparam: usize, sender: isize, button: isize) -> bool {
    // BN_CLICKED is zero; menu commands and focus notifications are not button clicks.
    wparam & 0xffff == BUTTON_ID && (wparam >> 16) & 0xffff == 0 && button != 0 && sender == button
}

#[cfg(windows)]
mod imp {
    use std::ffi::OsStr;
    use std::io::{self, Write};
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicBool, Ordering};

    use serde_json::json;
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, COLOR_WINDOW, CreateSolidBrush, DeleteObject, EndPaint, FillRect, HBRUSH, HDC,
        InvalidateRect, PAINTSTRUCT, UpdateWindow,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        BS_PUSHBUTTON, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        GW_HWNDPREV, GW_OWNER, GetDlgItem, GetMessageW, GetWindow, GetWindowRect, HMENU,
        HWND_BOTTOM, IsWindow, IsWindowVisible, MSG, PostQuitMessage, RegisterClassW,
        SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos, SetWindowTextW,
        ShowWindow, TranslateMessage, WM_COMMAND, WM_DESTROY, WM_PAINT, WM_PRINTCLIENT, WNDCLASSW,
        WS_CHILD, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_OVERLAPPEDWINDOW, WS_POPUP, WS_VISIBLE,
    };
    use windows::core::PCWSTR;

    use super::{
        BUTTON_ID, INITIAL_BUTTON_NAME, INITIAL_MARKER_RGBA, INVOKED_BUTTON_NAME,
        INVOKED_MARKER_RGBA, is_button_click,
    };

    static INVOKED: AtomicBool = AtomicBool::new(false);
    static PAINT_FAILED: AtomicBool = AtomicBool::new(false);

    struct OwnedWindow(HWND);

    impl Drop for OwnedWindow {
        fn drop(&mut self) {
            if !unsafe { IsWindow(Some(self.0)) }.as_bool() {
                return;
            }
            if let Err(error) = unsafe { DestroyWindow(self.0) } {
                let _ = write_signal(&format!("FIXTURE_WINDOW_CLEANUP_FAILED:{error}"));
            }
        }
    }

    fn write_signal(signal: &str) -> Result<(), String> {
        let mut stdout = io::stdout().lock();
        writeln!(stdout, "{signal}")
            .and_then(|()| stdout.flush())
            .map_err(|error| format!("write fixture signal: {error}"))
    }

    fn to_wide(value: &str) -> Vec<u16> {
        OsStr::new(value)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn paint_marker(hdc: HDC) {
        let rgba = if INVOKED.load(Ordering::Acquire) {
            INVOKED_MARKER_RGBA
        } else {
            INITIAL_MARKER_RGBA
        };
        let color =
            COLORREF(u32::from(rgba[0]) | u32::from(rgba[1]) << 8 | u32::from(rgba[2]) << 16);
        let brush = unsafe { CreateSolidBrush(color) };
        if brush.is_invalid() {
            PAINT_FAILED.store(true, Ordering::Release);
            let _ = write_signal("FIXTURE_PAINT_FAILED:CreateSolidBrush");
            return;
        }
        let rect = RECT {
            left: 250,
            top: 80,
            right: 310,
            bottom: 140,
        };
        let filled = unsafe { FillRect(hdc, &rect, brush) } != 0;
        let deleted = unsafe { DeleteObject(brush.into()) }.as_bool();
        if !filled || !deleted {
            PAINT_FAILED.store(true, Ordering::Release);
            let _ = write_signal(&format!(
                "FIXTURE_PAINT_FAILED:FillRect={filled};DeleteObject={deleted}"
            ));
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_COMMAND => {
                if let Ok(button) = unsafe { GetDlgItem(Some(hwnd), BUTTON_ID as i32) }
                    && is_button_click(wparam.0, lparam.0, button.0 as isize)
                {
                    let label = to_wide(INVOKED_BUTTON_NAME);
                    if let Err(error) = unsafe { SetWindowTextW(button, PCWSTR(label.as_ptr())) } {
                        let _ =
                            write_signal(&format!("FIXTURE_EFFECT_FAILED:SetWindowTextW:{error}"));
                        return LRESULT(0);
                    }
                    INVOKED.store(true, Ordering::Release);
                    let invalidated = unsafe { InvalidateRect(Some(hwnd), None, true) }.as_bool();
                    let updated = unsafe { UpdateWindow(hwnd) }.as_bool();
                    if !invalidated || !updated || PAINT_FAILED.load(Ordering::Acquire) {
                        let _ = write_signal(&format!(
                            "FIXTURE_EFFECT_FAILED:InvalidateRect={invalidated};UpdateWindow={updated};paintFailed={}",
                            PAINT_FAILED.load(Ordering::Acquire)
                        ));
                    } else if write_signal("BUTTON_CLICKED").is_err() {
                        unsafe { PostQuitMessage(1) };
                    }
                }
                LRESULT(0)
            }
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let hdc = unsafe { BeginPaint(hwnd, &mut paint) };
                paint_marker(hdc);
                if !unsafe { EndPaint(hwnd, &paint) }.as_bool() {
                    PAINT_FAILED.store(true, Ordering::Release);
                    let _ = write_signal("FIXTURE_PAINT_FAILED:EndPaint");
                }
                LRESULT(0)
            }
            WM_PRINTCLIENT => {
                paint_marker(HDC(wparam.0 as *mut core::ffi::c_void));
                LRESULT(0)
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    pub fn run_fixture_window(title: &str) -> Result<(), String> {
        INVOKED.store(false, Ordering::Release);
        PAINT_FAILED.store(false, Ordering::Release);
        let class_name = to_wide("WcmRustSmokeFixtureWindowClass");
        let window_title = to_wide(title);
        let button_class = to_wide("BUTTON");
        let button_label = to_wide(INITIAL_BUTTON_NAME);

        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as isize as *mut core::ffi::c_void),
            ..Default::default()
        };

        let atom = unsafe { RegisterClassW(&wc) };
        if atom == 0 {
            return Err("RegisterClassW failed for fixture window".to_owned());
        }

        let target = OwnedWindow(
            unsafe {
                CreateWindowExW(
                    WS_EX_NOACTIVATE,
                    PCWSTR(class_name.as_ptr()),
                    PCWSTR(window_title.as_ptr()),
                    WS_OVERLAPPEDWINDOW,
                    120,
                    120,
                    360,
                    220,
                    None,
                    None,
                    None,
                    Some(null_mut()),
                )
            }
            .map_err(|err| format!("CreateWindowExW failed: {err}"))?,
        );
        let hwnd = target.0;

        // Win32 parent ownership releases the child with the target window.
        let _button = unsafe {
            CreateWindowExW(
                Default::default(),
                PCWSTR(button_class.as_ptr()),
                PCWSTR(button_label.as_ptr()),
                WS_CHILD
                    | WS_VISIBLE
                    | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
                24,
                24,
                160,
                40,
                Some(hwnd),
                Some(HMENU(BUTTON_ID as isize as *mut core::ffi::c_void)),
                None,
                Some(null_mut()),
            )
        }
        .map_err(|err| format!("CreateWindowExW(BUTTON) failed: {err}"))?;

        let occluder_class = to_wide("STATIC");
        let occluder_title = to_wide("WcmRustSmokeOccluder");
        let occluder = OwnedWindow(
            unsafe {
                CreateWindowExW(
                    WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                    PCWSTR(occluder_class.as_ptr()),
                    PCWSTR(occluder_title.as_ptr()),
                    WS_POPUP,
                    120,
                    120,
                    360,
                    220,
                    Some(hwnd),
                    None,
                    None,
                    None,
                )
            }
            .map_err(|error| format!("CreateWindowExW(occluder) failed: {error}"))?,
        );

        let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
        let _ = unsafe { ShowWindow(occluder.0, SW_SHOWNOACTIVATE) };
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
        .map_err(|error| format!("lower fixture target and owned occluder: {error}"))?;
        let initial_neighbor = unsafe { GetWindow(hwnd, GW_HWNDPREV) }.map_err(|error| {
            format!("read fixture target predecessor before placement: {error}")
        })?;
        let placement_attempted = initial_neighbor != occluder.0;
        if placement_attempted {
            unsafe {
                SetWindowPos(
                    occluder.0,
                    Some(initial_neighbor),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE
                        | SWP_NOMOVE
                        | SWP_NOSIZE
                        | windows::Win32::UI::WindowsAndMessaging::SWP_NOOWNERZORDER,
                )
            }
            .map_err(|error| format!("place owned occluder immediately above target: {error}"))?;
        }
        let invalidated = unsafe { InvalidateRect(Some(hwnd), None, true) }.as_bool();
        let updated = unsafe { UpdateWindow(hwnd) }.as_bool();
        if !invalidated || !updated || PAINT_FAILED.load(Ordering::Acquire) {
            return Err(format!(
                "initial fixture paint failed; InvalidateRect={invalidated};UpdateWindow={updated};paintFailed={}",
                PAINT_FAILED.load(Ordering::Acquire)
            ));
        }
        let mut target_rect = RECT::default();
        let mut occluder_rect = RECT::default();
        unsafe { GetWindowRect(hwnd, &mut target_rect) }
            .map_err(|error| format!("read target fixture rect: {error}"))?;
        unsafe { GetWindowRect(occluder.0, &mut occluder_rect) }
            .map_err(|error| format!("read occluder fixture rect: {error}"))?;
        let neighbor = unsafe { GetWindow(hwnd, GW_HWNDPREV) }
            .map_err(|error| format!("read fixture occluder neighbor: {error}"))?;
        let owner = unsafe { GetWindow(occluder.0, GW_OWNER) }
            .map_err(|error| format!("read fixture occluder owner: {error}"))?;
        let metadata = json!({
            "targetHash": wcm_core::providers::hash_handle(hwnd.0 as isize),
            "occluderHash": wcm_core::providers::hash_handle(occluder.0.0 as isize),
            "targetPredecessorHash": wcm_core::providers::hash_handle(neighbor.0 as isize),
            "initialTargetPredecessorHash": wcm_core::providers::hash_handle(initial_neighbor.0 as isize),
            "occluderPlacementAttempted": placement_attempted,
            "occluderPlacementAcknowledged": placement_attempted.then_some(true),
            "occluderOwnerHash": wcm_core::providers::hash_handle(owner.0 as isize),
            "occluderOwnedByTarget": owner == hwnd,
            "occluderImmediatelyAboveTarget": neighbor == occluder.0,
            "targetVisible": unsafe { IsWindowVisible(hwnd) }.as_bool(),
            "occluderVisible": unsafe { IsWindowVisible(occluder.0) }.as_bool(),
            "targetContainedByOccluder": occluder_rect.left <= target_rect.left
                && occluder_rect.top <= target_rect.top && occluder_rect.right >= target_rect.right
                && occluder_rect.bottom >= target_rect.bottom,
            "rectObservationScope": "fixture-thread-window-rect-containment-and-neighbor",
            "noActivateStyle": true,
            "systemInputDispatched": false,
        });
        write_signal("READY")?;
        write_signal(&format!("OCCLUSION {metadata}"))?;

        let mut msg = MSG::default();
        loop {
            let status = unsafe { GetMessageW(&mut msg, None, 0, 0) };
            if status.0 == -1 {
                return Err("GetMessageW failed in fixture".to_string());
            }
            if status.0 == 0 {
                break;
            }
            let _ = unsafe { TranslateMessage(&msg) };
            let _ = unsafe { DispatchMessageW(&msg) };
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn run_fixture_window(_title: &str) -> Result<(), String> {
        Err("fixture-window requires Windows".to_owned())
    }
}

pub use imp::run_fixture_window;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_click_requires_exact_control_notification_and_sender() {
        assert!(is_button_click(BUTTON_ID, 77, 77));
        for (wparam, sender, button) in [
            (BUTTON_ID | (1 << 16), 77, 77),
            (BUTTON_ID | (5 << 16), 77, 77),
            (BUTTON_ID + 1, 77, 77),
            (BUTTON_ID, 78, 77),
            (BUTTON_ID, 0, 0),
        ] {
            assert!(!is_button_click(wparam, sender, button));
        }
    }
}
