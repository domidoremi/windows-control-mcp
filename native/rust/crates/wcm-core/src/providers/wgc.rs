//! Windows 11 `Windows.Graphics.Capture` (WGC) + Direct3D 11 background window capture engine.
//!
//! Captures occluded, DWM-composited, WinUI 3, WPF, Electron, Chromium, and GPU-accelerated
//! windows without stealing foreground focus or moving the physical mouse cursor.

/// Captured RGBA frame buffer produced by the WGC + D3D11 pipeline.
#[derive(Debug, Clone)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub border_disabled: bool,
    pub cursor_disabled: bool,
    pub driver_kind: &'static str,
}

/// Convert a row-pitched BGRA surface buffer (such as a D3D11 staging texture) into a tightly
/// packed RGBA buffer of `width * height * 4` bytes with opaque alpha.
pub fn copy_bgra_pitched_to_rgba(
    src: &[u8],
    width: u32,
    height: u32,
    row_pitch: usize,
) -> Option<Vec<u8>> {
    let w = width as usize;
    let h = height as usize;
    let row_bytes = w.checked_mul(4)?;
    if w == 0 || h == 0 || row_pitch < row_bytes {
        return None;
    }
    let required_src = (h.saturating_sub(1))
        .checked_mul(row_pitch)?
        .checked_add(row_bytes)?;
    if src.len() < required_src {
        return None;
    }
    let mut rgba = vec![0u8; w.checked_mul(h)?.checked_mul(4)?];
    for y in 0..h {
        let src_row = &src[y * row_pitch..y * row_pitch + row_bytes];
        let dst_row = &mut rgba[y * row_bytes..(y + 1) * row_bytes];
        for x in 0..w {
            let off = x * 4;
            dst_row[off] = src_row[off + 2];
            dst_row[off + 1] = src_row[off + 1];
            dst_row[off + 2] = src_row[off];
            dst_row[off + 3] = 0xff;
        }
    }
    Some(rgba)
}

#[cfg(windows)]
mod imp {
    use std::sync::{Arc, Mutex, OnceLock, mpsc};
    use std::time::Duration;

    use windows::Foundation::TypedEventHandler;
    use windows::Graphics::Capture::{
        Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
    };
    use windows::Graphics::DirectX::DirectXPixelFormat;
    use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Direct3D::{
        D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP,
    };
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
        D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
        D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Resource,
        ID3D11Texture2D,
    };
    use windows::Win32::Graphics::Dxgi::{
        DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, IDXGIDevice,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
    use windows::Win32::System::WinRT::Direct3D11::{
        CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
    };
    use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
    use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
    use windows::core::{IInspectable, Interface};

    use super::{CapturedFrame, copy_bgra_pitched_to_rgba};

    const FRAME_WAIT_TIMEOUT: Duration = Duration::from_millis(1500);

    thread_local! {
        static WINRT_MTA_INIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// Initialize WinRT MTA once per thread without tearing down the apartment while
    /// process-wide WinRT/D3D11 singletons remain cached in `D3D_POOL`.
    fn ensure_winrt_mta() {
        WINRT_MTA_INIT.with(|init| {
            if !init.get() {
                let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
                init.set(true);
            }
        });
    }

    struct SharedD3DContext {
        d3d_device: ID3D11Device,
        d3d_context: ID3D11DeviceContext,
        winrt_device: IDirect3DDevice,
        driver_kind: &'static str,
    }

    // SAFETY: D3D11 device + WinRT IDirect3DDevice are agile/thread-safe when access to
    // the immediate context is serialized behind the enclosing Mutex.
    unsafe impl Send for SharedD3DContext {}

    static D3D_POOL: OnceLock<Mutex<Option<SharedD3DContext>>> = OnceLock::new();
    static WGC_SUPPORTED: OnceLock<bool> = OnceLock::new();

    fn is_wgc_supported() -> bool {
        *WGC_SUPPORTED.get_or_init(|| GraphicsCaptureSession::IsSupported().unwrap_or(false))
    }

    fn create_d3d11_for_driver(
        driver: D3D_DRIVER_TYPE,
        driver_kind: &'static str,
    ) -> Result<SharedD3DContext, String> {
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        unsafe {
            D3D11CreateDevice(
                None,
                driver,
                windows::Win32::Foundation::HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }
        .map_err(|e| format!("D3D11CreateDevice({driver_kind}) failed: {e}"))?;

        let d3d_device = device.ok_or_else(|| "D3D11CreateDevice returned null device".to_string())?;
        let d3d_context =
            context.ok_or_else(|| "D3D11CreateDevice returned null context".to_string())?;
        // Required by WGC CreateFreeThreaded: DWM renders into textures on background threads
        // while we read back on the caller thread.
        if let Ok(mt) = d3d_device.cast::<ID3D11Multithread>() {
            let _ = unsafe { mt.SetMultithreadProtected(true) };
        }
        let dxgi_device: IDXGIDevice = d3d_device
            .cast()
            .map_err(|e| format!("cast IDXGIDevice failed: {e}"))?;
        let inspectable: IInspectable = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device) }
            .map_err(|e| format!("CreateDirect3D11DeviceFromDXGIDevice failed: {e}"))?;
        let winrt_device: IDirect3DDevice = inspectable
            .cast()
            .map_err(|e| format!("cast IDirect3DDevice failed: {e}"))?;
        Ok(SharedD3DContext {
            d3d_device,
            d3d_context,
            winrt_device,
            driver_kind,
        })
    }

    fn create_shared_d3d_context() -> Result<SharedD3DContext, String> {
        create_d3d11_for_driver(D3D_DRIVER_TYPE_HARDWARE, "hardware")
            .or_else(|_| create_d3d11_for_driver(D3D_DRIVER_TYPE_WARP, "warp"))
    }

    struct SessionGuard {
        session: GraphicsCaptureSession,
        frame_pool: Direct3D11CaptureFramePool,
    }

    impl Drop for SessionGuard {
        fn drop(&mut self) {
            let _ = self.session.Close();
            let _ = self.frame_pool.Close();
        }
    }

    fn create_capture_item_for_window(hwnd: HWND) -> Result<GraphicsCaptureItem, String> {
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(|e| format!("GraphicsCaptureItem interop factory failed: {e}"))?;
        unsafe { interop.CreateForWindow::<GraphicsCaptureItem>(hwnd) }
            .map_err(|e| format!("CreateForWindow failed: {e}"))
    }

    fn readback_texture_to_rgba(
        d3d_device: &ID3D11Device,
        d3d_context: &ID3D11DeviceContext,
        source_texture: &ID3D11Texture2D,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { source_texture.GetDesc(&mut desc) };
        if desc.Width == 0 || desc.Height == 0 {
            return Err("WGC surface has empty dimensions".to_string());
        }
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Width: desc.Width,
            Height: desc.Height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging: Option<ID3D11Texture2D> = None;
        unsafe { d3d_device.CreateTexture2D(&staging_desc, None, Some(&mut staging)) }
            .map_err(|e| format!("CreateTexture2D(staging) failed: {e}"))?;
        let staging = staging.ok_or_else(|| "CreateTexture2D returned null staging texture".to_string())?;

        let src_res: ID3D11Resource = source_texture
            .cast()
            .map_err(|e| format!("cast source ID3D11Resource failed: {e}"))?;
        let dst_res: ID3D11Resource = staging
            .cast()
            .map_err(|e| format!("cast staging ID3D11Resource failed: {e}"))?;
        unsafe { d3d_context.CopyResource(&dst_res, &src_res) };

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe { d3d_context.Map(&dst_res, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }
            .map_err(|e| format!("ID3D11DeviceContext::Map failed: {e}"))?;

        let total_bytes = (mapped.RowPitch as usize).saturating_mul(desc.Height as usize);
        let rgba_result = if mapped.pData.is_null() || total_bytes == 0 {
            Err("Mapped staging texture returned null pointer".to_string())
        } else {
            let slice = unsafe { std::slice::from_raw_parts(mapped.pData.cast::<u8>(), total_bytes) };
            copy_bgra_pitched_to_rgba(slice, desc.Width, desc.Height, mapped.RowPitch as usize)
                .ok_or_else(|| "Failed to convert BGRA staging buffer to RGBA".to_string())
        };
        unsafe { d3d_context.Unmap(&dst_res, 0) };
        let rgba = rgba_result?;
        Ok((desc.Width, desc.Height, rgba))
    }

    /// Capture a single frame from `hwnd` using Windows 11 `Windows.Graphics.Capture` + D3D11.
    /// Reuses a process-wide D3D11 device pool and disables the capture border/cursor by default.
    pub fn capture_window_frame(
        hwnd: HWND,
        capture_cursor: bool,
    ) -> Result<CapturedFrame, String> {
        ensure_winrt_mta();

        if !is_wgc_supported() {
            return Err("Windows.Graphics.Capture is not supported on this OS session".to_string());
        }

        let pool_mutex = D3D_POOL.get_or_init(|| Mutex::new(None));
        let mut guard = pool_mutex
            .lock()
            .map_err(|_| "WGC D3D11 device pool lock poisoned".to_string())?;

        if let Some(ctx) = guard.as_ref()
            && let Err(err) = unsafe { ctx.d3d_device.GetDeviceRemovedReason() }
            && (err.code() == DXGI_ERROR_DEVICE_REMOVED || err.code() == DXGI_ERROR_DEVICE_RESET)
        {
            *guard = None;
        }
        if guard.is_none() {
            *guard = Some(create_shared_d3d_context()?);
        }
        let ctx = guard
            .as_ref()
            .ok_or_else(|| "WGC D3D11 context unavailable".to_string())?;

        let item = create_capture_item_for_window(hwnd)?;
        let size = item
            .Size()
            .map_err(|e| format!("GraphicsCaptureItem::Size failed: {e}"))?;
        if size.Width <= 0 || size.Height <= 0 {
            return Err("GraphicsCaptureItem reported non-positive dimensions".to_string());
        }

        let frame_pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &ctx.winrt_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            1,
            size,
        )
        .map_err(|e| format!("Direct3D11CaptureFramePool::CreateFreeThreaded failed: {e}"))?;

        let session = frame_pool
            .CreateCaptureSession(&item)
            .map_err(|e| format!("CreateCaptureSession failed: {e}"))?;

        // Disable the yellow capture border on Windows 11 (best-effort; ignored on older builds).
        let border_disabled = session.SetIsBorderRequired(false).is_ok();
        let cursor_disabled = if capture_cursor {
            let _ = session.SetIsCursorCaptureEnabled(true);
            false
        } else {
            session.SetIsCursorCaptureEnabled(false).is_ok()
        };

        let (tx, rx) = mpsc::sync_channel::<()>(1);
        let tx_cell = Arc::new(Mutex::new(Some(tx)));
        let handler = TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(
            move |_pool, _args| {
                if let Ok(mut slot) = tx_cell.lock()
                    && let Some(sender) = slot.take()
                {
                    let _ = sender.try_send(());
                }
                Ok(())
            },
        );
        let token = frame_pool
            .FrameArrived(&handler)
            .map_err(|e| format!("FrameArrived registration failed: {e}"))?;

        let _session_guard = SessionGuard {
            session: session.clone(),
            frame_pool: frame_pool.clone(),
        };

        session
            .StartCapture()
            .map_err(|e| format!("GraphicsCaptureSession::StartCapture failed: {e}"))?;

        let arrived = rx.recv_timeout(FRAME_WAIT_TIMEOUT);
        let _ = frame_pool.RemoveFrameArrived(token);
        arrived.map_err(|_| "Timed out waiting for WGC frame arrival".to_string())?;

        let frame = frame_pool
            .TryGetNextFrame()
            .map_err(|e| format!("TryGetNextFrame failed: {e}"))?;
        let surface = frame
            .Surface()
            .map_err(|e| format!("Direct3D11CaptureFrame::Surface failed: {e}"))?;
        let access: IDirect3DDxgiInterfaceAccess = surface
            .cast()
            .map_err(|e| format!("cast IDirect3DDxgiInterfaceAccess failed: {e}"))?;
        let texture: ID3D11Texture2D = unsafe { access.GetInterface() }
            .map_err(|e| format!("IDirect3DDxgiInterfaceAccess::GetInterface failed: {e}"))?;

        let readback = readback_texture_to_rgba(&ctx.d3d_device, &ctx.d3d_context, &texture);
        let _ = frame.Close();

        let (width, height, rgba) = match readback {
            Ok(v) => v,
            Err(err) => {
                // Reset pooled device if it was lost during readback.
                if unsafe { ctx.d3d_device.GetDeviceRemovedReason() }.is_err() {
                    *guard = None;
                }
                return Err(err);
            }
        };

        Ok(CapturedFrame {
            width,
            height,
            rgba,
            border_disabled,
            cursor_disabled,
            driver_kind: ctx.driver_kind,
        })
    }
}

#[cfg(windows)]
pub use imp::capture_window_frame;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_bgra_pitched_to_rgba_handles_row_padding_and_channel_swap() {
        // 2x2 image with row_pitch = 12 (8 bytes pixels + 4 bytes padding per row)
        let src = [
            10u8, 20, 30, 0, 40, 50, 60, 0, 99, 99, 99, 99, // row 0 + padding
            1, 2, 3, 0, 4, 5, 6, 0, 88, 88, 88, 88, // row 1 + padding
        ];
        let rgba = copy_bgra_pitched_to_rgba(&src, 2, 2, 12).unwrap();
        assert_eq!(
            rgba,
            vec![
                30, 20, 10, 255, 60, 50, 40, 255, // row 0
                3, 2, 1, 255, 6, 5, 4, 255, // row 1
            ]
        );
    }

    #[test]
    fn copy_bgra_pitched_to_rgba_rejects_invalid_dimensions_or_short_buffer() {
        assert!(copy_bgra_pitched_to_rgba(&[0; 16], 0, 2, 8).is_none());
        assert!(copy_bgra_pitched_to_rgba(&[0; 16], 2, 0, 8).is_none());
        assert!(copy_bgra_pitched_to_rgba(&[0; 16], 2, 2, 4).is_none());
        assert!(copy_bgra_pitched_to_rgba(&[0; 8], 2, 2, 8).is_none());
    }
}
