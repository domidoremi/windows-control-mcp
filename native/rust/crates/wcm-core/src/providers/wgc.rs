//! Windows 11 `Windows.Graphics.Capture` (WGC) + Direct3D 11 background window capture engine.
//!
//! Captures the target window through WGC without global input or cursor APIs.
//! Rendering support and observed session effects require per-application validation.

/// Captured RGBA frame buffer produced by the WGC + D3D11 pipeline.
#[derive(Debug, Clone)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub border_disabled: bool,
    pub cursor_disabled: bool,
    pub driver_kind: &'static str,
    pub runtime_lifetime: &'static str,
}

#[cfg(windows)]
#[derive(Debug)]
pub(crate) enum CaptureError {
    Native(String),
    BudgetExceeded(super::capture_budget::FrameBudgetExceeded),
}

#[cfg(windows)]
#[derive(Debug)]
pub(crate) struct CaptureAttempt {
    pub result: Result<CapturedFrame, CaptureError>,
    pub cleanup: super::winrt::NativeCleanupReport,
    pub observation: CaptureObservation,
}

#[cfg(windows)]
#[derive(Debug, Clone, Default)]
pub(crate) struct CaptureObservation {
    pub cursor_setting: Option<Result<(), String>>,
    pub frame_timing: Option<serde_json::Value>,
    pub composed_100ns: Option<i64>,
}

#[cfg(windows)]
impl From<String> for CaptureError {
    fn from(error: String) -> Self {
        Self::Native(error)
    }
}

#[cfg(windows)]
impl From<super::capture_budget::FrameBudgetExceeded> for CaptureError {
    fn from(error: super::capture_budget::FrameBudgetExceeded) -> Self {
        Self::BudgetExceeded(error)
    }
}

#[cfg(windows)]
impl std::fmt::Display for CaptureError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Native(error) => formatter.write_str(error),
            Self::BudgetExceeded(error) => error.fmt(formatter),
        }
    }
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
        Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem,
        GraphicsCaptureSession,
    };
    use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
    use windows::Graphics::DirectX::DirectXPixelFormat;
    use windows::Graphics::SizeInt32;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Direct3D::{
        D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP,
    };
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
        D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
        D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Resource,
        ID3D11Texture2D,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
    use windows::Win32::Graphics::Dxgi::IDXGIDevice;
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    use windows::Win32::System::WinRT::Direct3D11::{
        CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
    };
    use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
    use windows::core::{IInspectable, Interface};

    use super::{CaptureAttempt, CaptureError, CaptureObservation, CapturedFrame, copy_bgra_pitched_to_rgba};
    use crate::providers::capture_budget::FrameByteBudget;
    use crate::providers::winrt::{NativeCleanupLog, WinRtApartmentGuard, WinRtCloseGuard, pin_system_module};

    const FRAME_WAIT_TIMEOUT: Duration = Duration::from_millis(1500);

    fn performance_counter() -> Option<i64> {
        let mut ticks = 0;
        unsafe { QueryPerformanceCounter(&mut ticks) }.ok()?;
        Some(ticks)
    }

    // SystemRelativeTime is the compositor's QPC timestamp in 100 ns units.
    // The application may have supplied the same pixels for many compositions.
    fn frame_timing(
        start: Option<i64>, received: Option<i64>, frequency: i64, composed: Option<i64>,
    ) -> (Option<i64>, serde_json::Value) {
        let to_100ns = |ticks: i64| {
            if ticks < 0 || frequency <= 0 {
                return None;
            }
            i64::try_from(i128::from(ticks) * 10_000_000 / i128::from(frequency)).ok()
        };
        let interval = start.zip(received).filter(|(start, end)| start <= end)
            .and_then(|(start, end)| to_100ns(start).zip(to_100ns(end)));
        let offset = interval.zip(composed.filter(|time| *time > 0))
            .map(|((start, _), frame)| frame - start);
        let span = interval.map(|(start, end)| end - start);
        let (within, reason) = match (offset, span) {
            (_, None) => (None, "counter_interval_unavailable"),
            (None, _) => (None, "frame_timestamp_unavailable"),
            (Some(delta), _) if delta < 0 => (Some(false), "before_start_capture"),
            (Some(delta), Some(duration)) if delta > duration => (Some(false), "after_frame_received"),
            _ => (Some(true), "within_capture_interval"),
        };
        // A future or uncheckable timestamp must not block subsequent snapshots.
        let order_stamp = composed.filter(|_| matches!((offset, span), (Some(delta), Some(duration)) if delta <= duration));
        (order_stamp, serde_json::json!({
            "withinCaptureInterval":within, "reason":reason,
            "compositionOffset100ns":offset, "captureInterval100ns":span,
            "applicationRedrawVerified":false,
        }))
    }

    struct SharedD3DContext {
        d3d_device: ID3D11Device,
        d3d_context: ID3D11DeviceContext,
        driver_kind: &'static str,
    }

    // Only native D3D objects are cached. WinRT wrappers are closed before caller teardown.
    static D3D_POOL: OnceLock<Mutex<Option<SharedD3DContext>>> = OnceLock::new();
    static WGC_SUPPORTED: OnceLock<bool> = OnceLock::new();
    static CAPTURE_RUNTIME_PIN: OnceLock<Result<(), String>> = OnceLock::new();

    /// Release the process cache after the last capture request at shutdown.
    pub fn release_device_on_shutdown() {
        // The process has finished serving requests. Drop native
        // references outside the lock, without unpinning GraphicsCapture.dll.
        if let Some(pool) = D3D_POOL.get() {
            let device = pool.lock().unwrap_or_else(|err| err.into_inner()).take();
            drop(device);
        }
    }

    fn ensure_capture_runtime_pinned() -> Result<(), String> {
        // WGC Close can leave native callbacks pending after apartment teardown.
        CAPTURE_RUNTIME_PIN.get_or_init(|| pin_system_module("GraphicsCapture.dll")).clone()
    }

    fn is_wgc_supported() -> Result<bool, String> {
        if let Some(supported) = WGC_SUPPORTED.get() {
            return Ok(*supported);
        }
        let supported = GraphicsCaptureSession::IsSupported()
            .map_err(|e| format!("GraphicsCaptureSession::IsSupported failed: {e}"))?;
        let _ = WGC_SUPPORTED.set(supported);
        Ok(supported)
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

        let d3d_device =
            device.ok_or_else(|| "D3D11CreateDevice returned null device".to_string())?;
        let d3d_context =
            context.ok_or_else(|| "D3D11CreateDevice returned null context".to_string())?;
        // Required by WGC CreateFreeThreaded: DWM renders into textures on background threads
        // while we read back on the caller thread.
        let mt = d3d_context
            .cast::<ID3D11Multithread>()
            .map_err(|e| format!("cast immediate context ID3D11Multithread failed: {e}"))?;
        let _ = unsafe { mt.SetMultithreadProtected(true) };
        if !unsafe { mt.GetMultithreadProtected() }.as_bool() {
            return Err(
                "D3D11 immediate context multithread protection was not enabled".to_string(),
            );
        }
        Ok(SharedD3DContext {
            d3d_device,
            d3d_context,
            driver_kind,
        })
    }

    fn create_winrt_device(d3d_device: &ID3D11Device) -> Result<IDirect3DDevice, String> {
        let dxgi_device: IDXGIDevice = d3d_device
            .cast()
            .map_err(|e| format!("cast IDXGIDevice failed: {e}"))?;
        let inspectable: IInspectable =
            unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device) }
                .map_err(|e| format!("CreateDirect3D11DeviceFromDXGIDevice failed: {e}"))?;
        inspectable
            .cast()
            .map_err(|e| format!("cast IDirect3DDevice failed: {e}"))
    }

    fn create_shared_d3d_context() -> Result<SharedD3DContext, String> {
        create_d3d11_for_driver(D3D_DRIVER_TYPE_HARDWARE, "hardware").or_else(|hardware_error| {
            create_d3d11_for_driver(D3D_DRIVER_TYPE_WARP, "warp")
                .map_err(|warp_error| format!("{hardware_error}; {warp_error}"))
        })
    }

    const REMOVE_FRAME_ARRIVED: &str = "Direct3D11CaptureFramePool.RemoveFrameArrived";

    struct FrameArrivedGuard<'a> {
        frame_pool: &'a Direct3D11CaptureFramePool,
        token: i64,
        cleanup: NativeCleanupLog,
    }

    impl Drop for FrameArrivedGuard<'_> {
        fn drop(&mut self) {
            self.cleanup.record(
                REMOVE_FRAME_ARRIVED,
                self.frame_pool.RemoveFrameArrived(self.token),
            );
        }
    }

    struct MappedTextureGuard<'a> {
        context: &'a ID3D11DeviceContext,
        resource: &'a ID3D11Resource,
    }

    impl Drop for MappedTextureGuard<'_> {
        fn drop(&mut self) {
            unsafe { self.context.Unmap(self.resource, 0) };
        }
    }

    fn create_capture_item_for_window(hwnd: HWND) -> Result<GraphicsCaptureItem, String> {
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(|e| format!("GraphicsCaptureItem interop factory failed: {e}"))?;
        unsafe { interop.CreateForWindow::<GraphicsCaptureItem>(hwnd) }
            .map_err(|e| {
                #[cfg(test)]
                report_capture_environment(hwnd);
                format!("CreateForWindow failed: {e}")
            })
    }

    #[cfg(test)]
    fn report_capture_environment(hwnd: HWND) {
        use windows::Win32::Graphics::Dwm::{
            DWMWA_CLOAKED, DwmGetWindowAttribute, DwmIsCompositionEnabled,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            GetSystemMetrics, IsIconic, IsWindowVisible, SM_CMONITORS, SM_REMOTESESSION,
        };

        // Keep CI diagnostics free of window handles, titles and captured content.
        let mut cloaked = 0_u32;
        let cloak = unsafe {
            DwmGetWindowAttribute(
                hwnd, DWMWA_CLOAKED, (&raw mut cloaked).cast(), size_of::<u32>() as u32,
            )
        }.map(|_| cloaked).map_err(|e| e.code());
        let composition = unsafe { DwmIsCompositionEnabled() }
            .map(|value| value.as_bool()).map_err(|e| e.code());
        eprintln!(
            "WGC CreateForWindow: visible={} minimized={} cloak={cloak:?} composition={composition:?} monitors={} remote={}",
            unsafe { IsWindowVisible(hwnd) }.as_bool(),
            unsafe { IsIconic(hwnd) }.as_bool(),
            unsafe { GetSystemMetrics(SM_CMONITORS) },
            unsafe { GetSystemMetrics(SM_REMOTESESSION) } != 0,
        );
    }

    fn positive_dimensions(source: &str, content: SizeInt32) -> Result<(u32, u32), String> {
        if content.Width <= 0 || content.Height <= 0 {
            return Err(format!(
                "{source} reported non-positive dimensions: {}x{}",
                content.Width, content.Height,
            ));
        }
        Ok((content.Width as u32, content.Height as u32))
    }

    fn validate_frame_content_size(
        (width, height): (u32, u32), surface_width: u32, surface_height: u32,
    ) -> Result<(u32, u32), String> {
        if width > surface_width || height > surface_height {
            return Err(format!(
                "WGC frame_content_size_exceeds_surface: content={width}x{height} surface={surface_width}x{surface_height}",
            ));
        }
        Ok((width, height))
    }

    fn readback_texture_to_rgba(
        d3d_device: &ID3D11Device,
        d3d_context: &ID3D11DeviceContext,
        source_texture: &ID3D11Texture2D,
        content_size: (u32, u32),
        frame_budget: FrameByteBudget,
    ) -> Result<(u32, u32, Vec<u8>), CaptureError> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { source_texture.GetDesc(&mut desc) };
        let (width, height) = validate_frame_content_size(content_size, desc.Width, desc.Height)?;
        frame_budget.validate(width, height, "wgc_frame_content_size")?;
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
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
        let staging =
            staging.ok_or_else(|| "CreateTexture2D returned null staging texture".to_string())?;

        let src_res: ID3D11Resource = source_texture
            .cast()
            .map_err(|e| format!("cast source ID3D11Resource failed: {e}"))?;
        let dst_res: ID3D11Resource = staging
            .cast()
            .map_err(|e| format!("cast staging ID3D11Resource failed: {e}"))?;
        let content_box = D3D11_BOX {
            left: 0, top: 0, front: 0, right: width, bottom: height, back: 1,
        };
        unsafe { d3d_context.CopySubresourceRegion(&dst_res, 0, 0, 0, 0, &src_res, 0, Some(&content_box)) };

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe { d3d_context.Map(&dst_res, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }
            .map_err(|e| format!("ID3D11DeviceContext::Map failed: {e}"))?;
        let _mapped_guard = MappedTextureGuard {
            context: d3d_context,
            resource: &dst_res,
        };

        let total_bytes = (mapped.RowPitch as usize)
            .checked_mul(height as usize)
            .filter(|bytes| *bytes > 0 && *bytes <= isize::MAX as usize)
            .ok_or_else(|| "Mapped staging texture byte length is invalid".to_string())?;
        if mapped.pData.is_null() {
            return Err("Mapped staging texture returned null pointer".to_string().into());
        }
        let slice = unsafe { std::slice::from_raw_parts(mapped.pData.cast::<u8>(), total_bytes) };
        let rgba =
            copy_bgra_pitched_to_rgba(slice, width, height, mapped.RowPitch as usize)
                .ok_or_else(|| "Failed to convert BGRA staging buffer to RGBA".to_string())?;
        Ok((width, height, rgba))
    }

    /// Capture a single frame from `hwnd` using Windows 11 `Windows.Graphics.Capture` + D3D11.
    /// Reuses a process-wide D3D11 device pool and disables the capture border/cursor by default.
    pub fn capture_window_frame(hwnd: HWND, capture_cursor: bool) -> Result<CapturedFrame, String> {
        let attempt = capture_window_frame_with_budget(hwnd, capture_cursor, FrameByteBudget::default());
        if attempt.cleanup.has_failure() {
            let original = match attempt.result {
                Ok(_) => "WGC frame readback completed; no frame was delivered".to_string(),
                Err(error) => error.to_string(),
            };
            return Err(format!(
                "{original}; WGC native cleanup failed: {}",
                serde_json::Value::Object(attempt.cleanup.payload()),
            ));
        }
        attempt.result.map_err(|error| error.to_string())
    }

    pub(crate) fn capture_window_frame_with_budget(
        hwnd: HWND,
        capture_cursor: bool,
        frame_budget: FrameByteBudget,
    ) -> CaptureAttempt {
        let cleanup = NativeCleanupLog::default();
        let mut observation = CaptureObservation::default();
        let result = capture_window_frame_dispatch(
            hwnd, capture_cursor, frame_budget, &cleanup, &mut observation,
        );
        // Dispatch has released all local guards, including the event registration and apartment.
        CaptureAttempt { result, cleanup: cleanup.snapshot(), observation }
    }

    fn capture_window_frame_dispatch(
        hwnd: HWND,
        capture_cursor: bool,
        frame_budget: FrameByteBudget,
        cleanup: &NativeCleanupLog,
        observation: &mut CaptureObservation,
    ) -> Result<CapturedFrame, CaptureError> {
        let _apartment = WinRtApartmentGuard::initialize_mta()
            .map_err(|e| format!("WGC RoInitialize(MTA) failed: {e}"))?;
        ensure_capture_runtime_pinned()?;

        if !is_wgc_supported()? {
            return Err("Windows.Graphics.Capture is not supported on this OS session".to_string().into());
        }

        // A non-input desktop can expose an item without a usable surface.
        // Reject it before initializing the process-wide D3D cache.
        let item = create_capture_item_for_window(hwnd)?;
        let size = item
            .Size()
            .map_err(|e| format!("GraphicsCaptureItem::Size failed: {e}"))?;
        let (width, height) = positive_dimensions("GraphicsCaptureItem", size)?;
        frame_budget.validate(width, height, "wgc_item_size")?;

        let pool_mutex = D3D_POOL.get_or_init(|| Mutex::new(None));
        let mut guard = pool_mutex
            .lock()
            .map_err(|_| "WGC D3D11 device pool lock poisoned".to_string())?;

        if guard.as_ref().is_some_and(|ctx| unsafe {
            ctx.d3d_device.GetDeviceRemovedReason()
        }.is_err()) {
            *guard = None;
        }
        if guard.is_none() {
            *guard = Some(create_shared_d3d_context()?);
        }
        let ctx = guard
            .as_ref()
            .ok_or_else(|| "WGC D3D11 context unavailable".to_string())?;
        let winrt_device = WinRtCloseGuard::new(
            create_winrt_device(&ctx.d3d_device)?,
            IDirect3DDevice::Close,
            "IDirect3DDevice.Close",
            cleanup,
        );

        let frame_pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &*winrt_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            1,
            size,
        )
        .map_err(|e| format!("Direct3D11CaptureFramePool::CreateFreeThreaded failed: {e}"))?;
        let frame_pool = WinRtCloseGuard::new(
            frame_pool, Direct3D11CaptureFramePool::Close,
            "Direct3D11CaptureFramePool.Close", cleanup,
        );

        let session = frame_pool
            .CreateCaptureSession(&item)
            .map_err(|e| format!("CreateCaptureSession failed: {e}"))?;
        let session = WinRtCloseGuard::new(
            session, GraphicsCaptureSession::Close, "GraphicsCaptureSession.Close", cleanup,
        );

        // Disable the yellow capture border on Windows 11 (best-effort; ignored on older builds).
        let border_disabled = session.SetIsBorderRequired(false).is_ok();
        let setting = session.SetIsCursorCaptureEnabled(capture_cursor)
            .map_err(|error| format!("SetIsCursorCaptureEnabled({capture_cursor}) failed: {error}"));
        let cursor_disabled = !capture_cursor && setting.is_ok();
        observation.cursor_setting = Some(setting);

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

        cleanup.register(REMOVE_FRAME_ARRIVED);
        let _event_guard = FrameArrivedGuard {
            frame_pool: &frame_pool,
            token,
            cleanup: cleanup.clone(),
        };

        let start = performance_counter();
        session
            .StartCapture()
            .map_err(|e| format!("GraphicsCaptureSession::StartCapture failed: {e}"))?;

        let arrived = rx.recv_timeout(FRAME_WAIT_TIMEOUT);
        arrived.map_err(|_| "Timed out waiting for WGC frame arrival".to_string())?;

        let frame = frame_pool
            .TryGetNextFrame()
            .map_err(|e| format!("TryGetNextFrame failed: {e}"))?;
        let frame = WinRtCloseGuard::new(
            frame, Direct3D11CaptureFrame::Close, "Direct3D11CaptureFrame.Close", cleanup,
        );
        let received = performance_counter();
        let mut frequency = 0;
        if unsafe { QueryPerformanceFrequency(&mut frequency) }.is_err() {
            frequency = 0;
        }
        let timestamp = frame.SystemRelativeTime();
        let composed = timestamp.as_ref().ok().map(|time| time.Duration);
        let (order_stamp, mut timing) = frame_timing(start, received, frequency, composed);
        observation.composed_100ns = order_stamp;
        if let Err(error) = timestamp {
            timing["timestampError"] = serde_json::json!(error.to_string());
        }
        observation.frame_timing = Some(timing);
        let content_size = frame.ContentSize()
            .map_err(|e| format!("Direct3D11CaptureFrame::ContentSize failed: {e}"))?;
        let content_size = positive_dimensions("WGC frame ContentSize", content_size)?;
        let surface = frame
            .Surface()
            .map_err(|e| format!("Direct3D11CaptureFrame::Surface failed: {e}"))?;
        let access: IDirect3DDxgiInterfaceAccess = surface
            .cast()
            .map_err(|e| format!("cast IDirect3DDxgiInterfaceAccess failed: {e}"))?;
        let texture: ID3D11Texture2D = unsafe { access.GetInterface() }
            .map_err(|e| format!("IDirect3DDxgiInterfaceAccess::GetInterface failed: {e}"))?;

        let readback = readback_texture_to_rgba(
            &ctx.d3d_device, &ctx.d3d_context, &texture, content_size, frame_budget,
        );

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
            runtime_lifetime: "process_pinned_system_module",
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::providers::winrt::{loaded_module_path, system_module_path, validate_system_module_path};

        #[test]
        fn frame_timing_compares_composition_to_capture_without_claiming_redraw() {
            for (stamp, expected, reason) in [
                (9_999_999, false, "before_start_capture"),
                (10_000_000, true, "within_capture_interval"),
                (15_000_000, true, "within_capture_interval"),
                (15_000_001, false, "after_frame_received"),
            ] {
                let (order_stamp, timing) = frame_timing(Some(24_000_000), Some(36_000_000), 24_000_000, Some(stamp));
                assert_eq!(order_stamp, (stamp <= 15_000_000).then_some(stamp));
                assert_eq!(timing["withinCaptureInterval"], expected);
                assert_eq!(timing["reason"], reason);
                assert_eq!(timing["compositionOffset100ns"], stamp - 10_000_000);
                assert_eq!(timing["captureInterval100ns"], 5_000_000);
                assert_eq!(timing["applicationRedrawVerified"], false);
            }
            let (_, late) = frame_timing(Some(i64::MAX - 1), Some(i64::MAX), 10_000_000, Some(i64::MAX));
            assert_eq!(late["compositionOffset100ns"], 1);
        }

        #[test]
        fn frame_timing_never_infers_freshness_from_missing_or_invalid_timestamps() {
            for (start, end, frequency) in [
                (None, Some(1), 1), (Some(1), None, 1), (Some(1), Some(2), 0),
                (Some(3), Some(2), 20_000_000), (Some(1), Some(i64::MAX), 1),
            ] {
                let (order_stamp, timing) = frame_timing(start, end, frequency, Some(1));
                assert!(order_stamp.is_none());
                assert!(timing["withinCaptureInterval"].is_null());
                assert_eq!(timing["reason"], "counter_interval_unavailable");
            }
            for stamp in [None, Some(0), Some(-1)] {
                let (order_stamp, timing) = frame_timing(Some(1), Some(2), 10_000_000, stamp);
                assert!(order_stamp.is_none());
                assert!(timing["withinCaptureInterval"].is_null());
                assert_eq!(timing["reason"], "frame_timestamp_unavailable");
                assert_eq!(timing["captureInterval100ns"], 1);
            }
        }

        #[test]
        fn windows_counter_bounds_are_usable_without_a_capture_session() {
            let start = performance_counter();
            let mut frequency = 0;
            unsafe { QueryPerformanceFrequency(&mut frequency) }.unwrap();
            let (_, timing) = frame_timing(start, performance_counter(), frequency, None);
            assert!(timing["captureInterval100ns"].is_u64());
            assert!(timing["withinCaptureInterval"].is_null());
        }

        #[test]
        fn system_module_path_validation_requires_the_expected_directory_and_filename() {
            let expected: Vec<u16> = "C:\\Windows\\System32\\GraphicsCapture.dll".encode_utf16().collect();
            let same: Vec<u16> = "c:\\WINDOWS\\system32\\GRAPHICSCAPTURE.DLL".encode_utf16().collect();
            validate_system_module_path(&expected, &same).unwrap();
            for other in [
                "C:\\Other\\GraphicsCapture.dll",
                "C:\\Windows\\System32\\Other.dll",
                "C:\\Windows\\System32\\GraphicsCapture.dll.extra",
            ] {
                assert!(validate_system_module_path(&expected, &other.encode_utf16().collect::<Vec<_>>()).is_err());
            }
        }

        #[test]
        fn pinned_capture_runtime_is_the_resolved_system_module() {
            ensure_capture_runtime_pinned().unwrap();
            let path = system_module_path("GraphicsCapture.dll").unwrap();
            let module = unsafe {
                windows::Win32::System::LibraryLoader::GetModuleHandleW(windows::core::PCWSTR(path.as_ptr()))
            }.unwrap();
            validate_system_module_path(&path[..path.len() - 1], &loaded_module_path(module).unwrap()).unwrap();
        }

        #[test]
        fn invalid_wgc_dimensions_preserve_signed_readback_before_surface_access() {
            for source in ["GraphicsCaptureItem", "WGC frame ContentSize"] {
                for (width, height) in [(0, 0), (0, 1), (1, 0), (-1, 1), (1, -1)] {
                    let size = SizeInt32 { Width: width, Height: height };
                    assert_eq!(positive_dimensions(source, size).unwrap_err(),
                        format!("{source} reported non-positive dimensions: {width}x{height}"));
                }
            }
        }

        #[test]
        fn frame_content_size_excludes_unused_surface_regions_and_rejects_clipping() {
            let check = |width, height| {
                let size = positive_dimensions("WGC frame ContentSize", SizeInt32 { Width: width, Height: height })?;
                validate_frame_content_size(size, 4, 3)
            };
            assert_eq!(check(4, 3).unwrap(), (4, 3));
            assert_eq!(check(2, 1).unwrap(), (2, 1));
            for (width, height) in [(0, 1), (1, 0), (-1, 1), (1, -1), (5, 3), (4, 4)] {
                assert!(check(width, height).is_err());
            }
        }

        #[test]
        fn d3d11_readback_copies_only_the_valid_content_rectangle() {
            use windows::Win32::Graphics::Direct3D11::{D3D11_SUBRESOURCE_DATA, D3D11_USAGE_DEFAULT};

            let ctx = create_d3d11_for_driver(D3D_DRIVER_TYPE_WARP, "warp").unwrap();
            let pixels: Vec<u8> = (0u8..3).flat_map(|y| (0u8..4).flat_map(move |x| [x + 1, y + 5, x + y + 10, 0])).collect();
            let desc = D3D11_TEXTURE2D_DESC {
                Width: 4, Height: 3, MipLevels: 1, ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                ..Default::default()
            };
            let initial = D3D11_SUBRESOURCE_DATA {
                pSysMem: pixels.as_ptr().cast(), SysMemPitch: 16, SysMemSlicePitch: 0,
            };
            let mut texture = None;
            unsafe { ctx.d3d_device.CreateTexture2D(&desc, Some(&initial), Some(&mut texture)) }.unwrap();
            let texture = texture.unwrap();
            let (width, height, rgba) = readback_texture_to_rgba(
                &ctx.d3d_device, &ctx.d3d_context, &texture, (2, 2),
                FrameByteBudget::new(16),
            ).unwrap();
            assert_eq!((width, height), (2, 2));
            assert_eq!(rgba, vec![
                10, 5, 1, 255, 11, 5, 2, 255,
                11, 6, 1, 255, 12, 6, 2, 255,
            ]);
            let clipped = readback_texture_to_rgba(
                &ctx.d3d_device, &ctx.d3d_context, &texture, (5, 3),
                FrameByteBudget::default(),
            ).unwrap_err();
            assert!(clipped.to_string().contains("frame_content_size_exceeds_surface"), "{clipped}");
            // Initial 2x2 bounds fit; the actual 4x3 frame must not allocate a
            // new capture staging texture or RGBA plane beyond that budget.
            let enlarged = readback_texture_to_rgba(
                &ctx.d3d_device, &ctx.d3d_context, &texture, (4, 3),
                FrameByteBudget::new(16),
            ).unwrap_err();
            let CaptureError::BudgetExceeded(exceeded) = enlarged else {
                panic!("Expected a typed budget failure for an enlarged frame: {enlarged}");
            };
            let error = exceeded.into_provider_error("test-wgc");
            assert_eq!(error.code, "budget_exceeded");
            assert_eq!(error.payload["captureFrameByteCount"], serde_json::json!(48));
            assert_eq!(error.payload["captureStage"], serde_json::json!("wgc_frame_content_size"));
            assert_eq!(error.payload["overBudgetFrameAllocationAttempted"], serde_json::json!(false));
            unsafe { ctx.d3d_device.GetDeviceRemovedReason() }.unwrap();
        }

        #[test]
        fn d3d11_immediate_context_enables_multithread_protection() {
            let ctx = create_d3d11_for_driver(D3D_DRIVER_TYPE_WARP, "warp").unwrap();
            let mt = ctx.d3d_context.cast::<ID3D11Multithread>().unwrap();
            assert!(unsafe { mt.GetMultithreadProtected() }.as_bool());
        }

        #[test]
        fn native_device_can_be_rewrapped_after_winrt_apartment_teardown() {
            let cleanup = NativeCleanupLog::default();
            let ctx = {
                let _apartment = WinRtApartmentGuard::initialize_mta().unwrap();
                let ctx = create_d3d11_for_driver(D3D_DRIVER_TYPE_WARP, "warp").unwrap();
                let wrapper = WinRtCloseGuard::new(
                    create_winrt_device(&ctx.d3d_device).unwrap(),
                    IDirect3DDevice::Close,
                    "IDirect3DDevice.Close",
                    &cleanup,
                );
                wrapper.Trim().unwrap();
                ctx
            };
            let _apartment = WinRtApartmentGuard::initialize_mta().unwrap();
            let wrapper = WinRtCloseGuard::new(
                create_winrt_device(&ctx.d3d_device).unwrap(),
                IDirect3DDevice::Close,
                "IDirect3DDevice.Close",
                &cleanup,
            );
            wrapper.Trim().unwrap();
            unsafe { ctx.d3d_device.GetDeviceRemovedReason() }.unwrap();
            drop(wrapper);
            let report = cleanup.snapshot().payload();
            assert_eq!(report["registeredPrimitives"], serde_json::json!(2));
            assert_eq!(report["pendingPrimitives"], serde_json::json!([]));
            assert_eq!(report["primitiveAcknowledgements"], serde_json::json!(2));
            assert_eq!(report["apiAcknowledged"], serde_json::json!(true));
            assert_eq!(report["resourceReleaseVerified"], serde_json::json!(false));
        }

        #[test]
        fn wgc_frame_teardown_preserves_ocr_runtime_on_another_thread() {
            use windows::Win32::Graphics::Gdi::UpdateWindow;
            use windows::Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, HWND_BOTTOM, SW_SHOWNOACTIVATE,
                SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos, ShowWindow,
                WS_EX_NOACTIVATE, WS_OVERLAPPEDWINDOW,
            };
            use windows::core::w;

            struct TestWindow(HWND);
            impl Drop for TestWindow {
                fn drop(&mut self) {
                    let _ = unsafe { DestroyWindow(self.0) };
                }
            }

            let window = TestWindow(unsafe {
                CreateWindowExW(
                    WS_EX_NOACTIVATE, w!("STATIC"), w!("WCM runtime lifetime test"),
                    WS_OVERLAPPEDWINDOW, 40, 40, 240, 160, None, None, None, None,
                )
            }.unwrap());
            let _ = unsafe { ShowWindow(window.0, SW_SHOWNOACTIVATE) };
            unsafe {
                SetWindowPos(
                    window.0, Some(HWND_BOTTOM), 0, 0, 0, 0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                )
            }.unwrap();
            let _ = unsafe { UpdateWindow(window.0) };
            let raw = window.0.0 as isize;
            let rejected = std::thread::spawn(move || {
                capture_window_frame_with_budget(
                    HWND(raw as *mut std::ffi::c_void), false, FrameByteBudget::new(16),
                )
            }).join().unwrap();
            let cleanup = rejected.cleanup.payload();
            assert_eq!(cleanup["registeredPrimitives"], serde_json::json!(0));
            assert_eq!(cleanup["primitiveAttempts"], serde_json::json!(0),
                "WGC budget probe result: {:?}, cleanup: {cleanup:?}", rejected.result.as_ref().err());
            assert_eq!(cleanup.get("apiAcknowledged"), Some(&serde_json::Value::Null));
            assert_eq!(cleanup["observationComplete"], serde_json::json!(true));
            assert_eq!(cleanup["resourceReleaseVerified"], serde_json::json!(false));
            let error = rejected.result.unwrap_err();
            let CaptureError::BudgetExceeded(exceeded) = error else {
                panic!("Expected the owned window item size to exceed the frame budget: {error}");
            };
            let error = exceeded.into_provider_error("test-wgc");
            assert_eq!(error.payload["captureStage"], serde_json::json!("wgc_item_size"));
            assert_eq!(error.payload["overBudgetFrameAllocationAttempted"], serde_json::json!(false));
            let frame = std::thread::spawn(move || {
                capture_window_frame(HWND(raw as *mut std::ffi::c_void), false)
            }).join().unwrap().unwrap();
            assert!(frame.width > 0 && frame.height > 0);
            assert_eq!(frame.runtime_lifetime, "process_pinned_system_module");
            // The capture worker has exited, including RoUninitialize; late callbacks retain code.
            assert!(unsafe {
                windows::Win32::System::LibraryLoader::GetModuleHandleW(w!("GraphicsCapture.dll"))
            }.is_ok());
            drop(window);
            std::thread::spawn(|| {
                let white = vec![255; 160 * 60 * 4];
                let result = crate::providers::ocr::recognize_rgba_buffer(&white, 160, 60, None).unwrap();
                assert!(result.full_text.trim().is_empty());
            }).join().unwrap();
        }
    }
}

#[cfg(windows)]
pub use imp::capture_window_frame;

#[cfg(windows)]
pub(crate) use imp::capture_window_frame_with_budget;

#[cfg(windows)]
pub use imp::release_device_on_shutdown;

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
