#[cfg(windows)]
mod imp {
    use std::fs::{self, File};
    use std::io::BufWriter;
    use std::path::Path;

    use serde_json::json;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC,
        CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetDC, HBITMAP, HDC,
        HGDIOBJ, ReleaseDC, SRCCOPY, SelectObject,
    };
    use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
    use windows::Win32::UI::WindowsAndMessaging::IsIconic;

    use crate::providers::ProviderError;
    use crate::providers::window::{find_window_by_hash, window_rect};
    use crate::types::JsonObject;

    const PW_RENDERFULLCONTENT: PRINT_WINDOW_FLAGS = PRINT_WINDOW_FLAGS(2);

    struct ScreenDcGuard(HDC);
    impl Drop for ScreenDcGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                let _ = unsafe { ReleaseDC(None, self.0) };
            }
        }
    }

    struct CompatDcGuard(HDC);
    impl Drop for CompatDcGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                let _ = unsafe { DeleteDC(self.0) };
            }
        }
    }

    struct BitmapGuard(HBITMAP);
    impl Drop for BitmapGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                let _ = unsafe { DeleteObject(HGDIOBJ(self.0.0)) };
            }
        }
    }

    struct SelectGuard {
        dc: HDC,
        prev: HGDIOBJ,
    }
    impl Drop for SelectGuard {
        fn drop(&mut self) {
            if !self.prev.is_invalid() {
                let _ = unsafe { SelectObject(self.dc, self.prev) };
            }
        }
    }

    fn write_rgba_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), ProviderError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| ProviderError::unavailable(format!("create_dir_all failed: {e}")))?;
        }
        let file = File::create(path)
            .map_err(|e| ProviderError::unavailable(format!("create PNG failed: {e}")))?;
        let writer = BufWriter::new(file);
        let mut encoder = png::Encoder::new(writer, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut png_writer = encoder
            .write_header()
            .map_err(|e| ProviderError::unavailable(format!("PNG header failed: {e}")))?;
        png_writer
            .write_image_data(rgba)
            .map_err(|e| ProviderError::unavailable(format!("PNG write failed: {e}")))?;
        Ok(())
    }

    fn capture_window_or_screen(
        hwnd: HWND,
        left: i32,
        top: i32,
        width: u32,
        height: u32,
        output_path: &Path,
    ) -> Result<(&'static str, bool), ProviderError> {
        let screen_dc = ScreenDcGuard(unsafe { GetDC(None) });
        if screen_dc.0.is_invalid() {
            return Err(ProviderError::unavailable("GetDC failed"));
        }
        let mem_dc = CompatDcGuard(unsafe { CreateCompatibleDC(Some(screen_dc.0)) });
        if mem_dc.0.is_invalid() {
            return Err(ProviderError::unavailable("CreateCompatibleDC failed"));
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                biSizeImage: width.saturating_mul(height).saturating_mul(4),
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let bitmap = BitmapGuard(
            unsafe {
                CreateDIBSection(
                    Some(mem_dc.0),
                    &bmi,
                    DIB_RGB_COLORS,
                    &mut bits,
                    None,
                    0,
                )
            }
            .map_err(|e| ProviderError::unavailable(format!("CreateDIBSection failed: {e}")))?,
        );
        if bits.is_null() {
            return Err(ProviderError::unavailable("CreateDIBSection returned null bits"));
        }
        let prev = unsafe { SelectObject(mem_dc.0, HGDIOBJ(bitmap.0.0)) };
        if prev.is_invalid() {
            return Err(ProviderError::unavailable("SelectObject failed"));
        }
        let _select_guard = SelectGuard {
            dc: mem_dc.0,
            prev,
        };

        // Prefer PrintWindow(PW_RENDERFULLCONTENT) for occluded/modern windows, fall back to BitBlt.
        let (method, reliable) =
            if unsafe { PrintWindow(hwnd, mem_dc.0, PW_RENDERFULLCONTENT) }.as_bool() {
                ("print-window-render-full-content", true)
            } else {
                unsafe {
                    BitBlt(
                        mem_dc.0,
                        0,
                        0,
                        width as i32,
                        height as i32,
                        Some(screen_dc.0),
                        left,
                        top,
                        SRCCOPY | CAPTUREBLT,
                    )
                }
                .map_err(|e| ProviderError::unavailable(format!("BitBlt failed: {e}")))?;
                ("desktop-copy-from-screen-target-visible", false)
            };
        let _ = unsafe { GdiFlush() };

        let pixel_count = (width as usize).saturating_mul(height as usize);
        let src = unsafe { std::slice::from_raw_parts(bits.cast::<u8>(), pixel_count * 4) };
        let mut rgba = vec![0u8; pixel_count * 4];
        for i in 0..pixel_count {
            let idx = i * 4;
            rgba[idx] = src[idx + 2];
            rgba[idx + 1] = src[idx + 1];
            rgba[idx + 2] = src[idx];
            rgba[idx + 3] = 0xff;
        }
        write_rgba_png(output_path, width, height, &rgba)?;
        Ok((method, reliable))
    }

    pub fn screenshot_capture(
        window_handle_hash: &str,
        output_path: &Path,
    ) -> Result<JsonObject, ProviderError> {
        let Some(hwnd) = find_window_by_hash(window_handle_hash) else {
            let mut payload = JsonObject::new();
            payload.insert("ok".to_string(), json!(false));
            payload.insert("provider".to_string(), json!("windows-rust"));
            payload.insert("mode".to_string(), json!("rust-win32"));
            payload.insert("code".to_string(), json!("target_not_found"));
            payload.insert(
                "message".to_string(),
                json!("windowHandleHash did not match a current top-level window."),
            );
            payload.insert("captureMethod".to_string(), json!("none"));
            payload.insert("captureReliable".to_string(), json!(false));
            payload.insert("fallbackRequired".to_string(), json!(true));
            payload.insert("windowHandleHash".to_string(), json!(window_handle_hash));
            payload.insert("windowsStatus".to_string(), json!("available"));
            return Err(ProviderError::new(
                "target_not_found",
                "windowHandleHash did not match a current top-level window.",
                payload,
            ));
        };

        let rect = window_rect(hwnd)
            .ok_or_else(|| ProviderError::unavailable("GetWindowRect failed"))?;
        let minimized = unsafe { IsIconic(hwnd) }.as_bool();
        let left = rect.left;
        let top = rect.top;
        let width = (rect.right - rect.left).max(0) as u32;
        let height = (rect.bottom - rect.top).max(0) as u32;

        let (capture_method, capture_reliable, window_state, cap_w, cap_h) = if minimized {
            write_rgba_png(output_path, 1, 1, &[0, 0, 0, 0])?;
            ("minimized-window-metadata-only", false, "minimized", width, height)
        } else {
            let cw = width.max(1);
            let ch = height.max(1);
            let (method, reliable) =
                capture_window_or_screen(hwnd, left, top, cw, ch, output_path)?;
            (method, reliable, "visible", cw, ch)
        };

        let bytes = fs::metadata(output_path).map(|m| m.len()).unwrap_or(0);
        let mut out = JsonObject::new();
        out.insert("ok".to_string(), json!(true));
        out.insert("provider".to_string(), json!("windows-rust"));
        out.insert("mode".to_string(), json!("rust-win32"));
        out.insert("path".to_string(), json!(output_path.display().to_string()));
        out.insert("bytes".to_string(), json!(bytes));
        out.insert("width".to_string(), json!(cap_w));
        out.insert("height".to_string(), json!(cap_h));
        out.insert("left".to_string(), json!(left));
        out.insert("top".to_string(), json!(top));
        out.insert("captureMethod".to_string(), json!(capture_method));
        out.insert("captureReliable".to_string(), json!(capture_reliable));
        out.insert("fallbackRequired".to_string(), json!(!capture_reliable));
        out.insert("windowState".to_string(), json!(window_state));
        out.insert("windowHandleHash".to_string(), json!(window_handle_hash));
        out.insert("windowsStatus".to_string(), json!("available"));
        Ok(out)
    }
}

#[cfg(windows)]
pub use imp::screenshot_capture;

#[cfg(not(windows))]
pub fn screenshot_capture(
    _window_handle_hash: &str,
    _output_path: &std::path::Path,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "Win32 screenshot provider is only available on Windows.",
    ))
}
