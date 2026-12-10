#[cfg(windows)]
mod imp {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, HBRUSH};
    use windows::Win32::UI::WindowsAndMessaging::{
        BS_PUSHBUTTON, CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HMENU,
        MSG, PostQuitMessage, RegisterClassW, SW_SHOWNOACTIVATE, ShowWindow, TranslateMessage,
        WINDOW_EX_STYLE, WM_COMMAND, WM_DESTROY, WNDCLASSW, WS_CHILD, WS_OVERLAPPEDWINDOW,
        WS_VISIBLE,
    };
    use windows::core::PCWSTR;

    const BUTTON_ID: usize = 1001;

    fn to_wide(value: &str) -> Vec<u16> {
        OsStr::new(value)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_COMMAND => {
                let control_id = wparam.0 & 0xFFFF;
                if control_id == BUTTON_ID {
                    println!("BUTTON_CLICKED");
                }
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
        let class_name = to_wide("WcmRustSmokeFixtureWindowClass");
        let window_title = to_wide(title);
        let button_class = to_wide("BUTTON");
        let button_label = to_wide("Smoke Invoke");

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

        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class_name.as_ptr()),
                PCWSTR(window_title.as_ptr()),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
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
        .map_err(|err| format!("CreateWindowExW failed: {err}"))?;

        let _button = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(button_class.as_ptr()),
                PCWSTR(button_label.as_ptr()),
                WS_CHILD | WS_VISIBLE | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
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

        let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
        println!("READY");

        let mut msg = MSG::default();
        loop {
            let status = unsafe { GetMessageW(&mut msg, None, 0, 0) };
            if status.0 <= 0 {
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
