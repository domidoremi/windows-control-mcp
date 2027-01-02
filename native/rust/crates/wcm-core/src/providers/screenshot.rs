/// Policy for handling minimized windows during background screenshot capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MinimizedStrategy {
    /// Never alter window state; report `minimized_no_frame` cleanly.
    #[default]
    ReportOnly,
    /// Attempt non-intrusive `SW_SHOWNOACTIVATE` + bottom Z-order wake so DWM resumes composition.
    BackgroundWake,
}

impl MinimizedStrategy {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim) {
            Some("background_wake") => Self::BackgroundWake,
            _ => Self::ReportOnly,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReportOnly => "report_only",
            Self::BackgroundWake => "background_wake",
        }
    }
}

/// Options controlling background window screenshot capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CaptureOptions {
    pub minimized_strategy: MinimizedStrategy,
    pub capture_cursor: bool,
}

#[derive(Debug, Clone, Copy, serde::Serialize)]
pub(crate) struct CaptureRegion {
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
}

impl CaptureRegion {
    pub(crate) fn parse(value: &serde_json::Value, path: &str) -> Result<Self, String> {
        if let Some(issue) = crate::schema_validation::validate_against_schema(
            value, &crate::catalog::CAPTURE_REGION_SCHEMA, path,
        ) {
            return Err(issue.path);
        }
        // JSON Schema also accepts integral floating-point values such as 1.0.
        let pixel = |name: &str| value[name].as_f64().unwrap() as u32;
        Ok(Self {
            left: pixel("left"), top: pixel("top"), width: pixel("width"), height: pixel("height"),
        })
    }
}

impl CaptureOptions {
    pub(crate) fn for_visual_query(
        query: &crate::types::JsonObject,
    ) -> Result<Self, crate::providers::ProviderError> {
        let minimized_strategy = match query.get("minimizedStrategy") {
            None => MinimizedStrategy::default(),
            Some(value) => serde_json::from_value(value.clone()).map_err(|_| {
                let message = "query.minimizedStrategy must be report_only or background_wake.";
                let mut error = crate::providers::ProviderError::new(
                    "validation_failed", message,
                    serde_json::json!({
                        "route": "none", "dispatched": false, "observationCompleted": false,
                        "observationStatus": "unavailable", "intrusiveFallbackRequired": false,
                        "minimizedWakeAttempted": false, "minimizedWakeApplied": false,
                        "verified": false,
                        "degradedReason": "minimized_strategy_invalid",
                    }).as_object().cloned().unwrap_or_default(),
                );
                mark_capture_not_attempted(&mut error.payload);
                error
            })?,
        };
        Ok(Self { minimized_strategy, capture_cursor: false })
    }
}

pub(crate) fn mark_capture_not_attempted(payload: &mut crate::types::JsonObject) {
    for key in [
        "captureAttempted", "captureProduced", "captureFrameReadbackCompleted",
        "captureOutputDelivered", "printWindowFallbackAttempted",
    ] {
        payload.insert(key.to_string(), serde_json::json!(false));
    }
    payload.insert("captureRoute".to_string(), serde_json::json!("none"));
    payload.insert("captureReliable".to_string(), serde_json::json!(false));
}

/// Capture diagnostics shared by visual resolvers and their runtime consumers.
pub(crate) fn copy_capture_evidence(
    source: &crate::types::JsonObject,
    destination: &mut crate::types::JsonObject,
) {
    for key in [
        "backgroundSafe", "foregroundPreserved", "cursorPreserved", "sessionObservationReason",
        "ocrCleanup", "ocrRecognitionAttempted", "ocrRecognitionCompleted", "ocrResultDelivered",
        "ocrMaxImageDimension", "ocrImageDimensions", "ocrRegion", "occurrence", "matchCount", "totalLines",
        "windowMinimizedBefore", "windowMinimizedAfter",
        "windowStateChanged", "minimizedStrategy", "observationCompleted", "observationStatus",
        "minimizedWakeAttempted", "minimizedWakeApplied", "wokeFromMinimized",
        "zOrderLowered", "wakeZOrderAtBottom", "wakeZOrderAboveShell", "wakeZOrderBoundary",
        "wakeZOrderObservationScope", "wakeSettledZOrder", "wakeSettledMinimized",
        "wakeForegroundPreserved", "wakeCursorPreserved", "wakeError",
        "wakeTargetIdentityScope", "wakeTargetIdentityPhase", "wakeTargetIdentityMatched",
    ] {
        if let Some(value) = source.get(key) {
            destination.insert(key.to_string(), value.clone());
        }
    }
    copy_native_capture_evidence(source, destination);
}

/// Native frame/cleanup diagnostics without caller or worker session samples.
pub(crate) fn copy_native_capture_evidence(
    source: &crate::types::JsonObject,
    destination: &mut crate::types::JsonObject,
) {
    for key in [
        "captureRoute", "captureReliable", "degradedReason", "intrusiveFallbackRequired",
        "visualTargetIdentityScope", "visualTargetIdentityPhase", "visualTargetIdentityMatched",
        "wgcError", "wgcRuntimeLifetime", "wgcCleanup", "wgcCleanupFailed", "wgcFrameTiming",
        "captureCursorRequested", "wgcCursorSettingAcknowledged", "wgcCursorSettingError",
        "wgcCursorDisabled", "wgcBorderDisabled", "d3dDriver", "allBlackFrame",
        "captureStage", "captureBounds", "captureDimensionLimit", "dpiContextRestored",
        "dpiContextError", "printWindowFrameProduced", "printWindowSourceDimensions",
        "printWindowResampled", "printWindowNativeBounds",
        "captureAttempted", "captureProduced", "captureFrameDimensions",
        "captureFrameByteCount", "captureFrameByteBudget",
        "overBudgetFrameAllocationAttempted", "printWindowFallbackAttempted",
        "captureFrameReadbackCompleted", "captureOutputDelivered",
        "printWindowWorker",
    ] {
        if let Some(value) = source.get(key) {
            destination.insert(key.to_string(), value.clone());
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::cell::RefCell;
    use std::fs::{self, File, OpenOptions};
    use std::io::{BufWriter, Write};
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    use serde_json::json;
    use sha2::{Digest, Sha256};
    use windows::Win32::Foundation::{HWND, POINT};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection,
        DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetDC, HBITMAP, HDC, HGDIOBJ, ReleaseDC,
        SelectObject,
    };
    use windows::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
    use windows::Win32::UI::HiDpi::PhysicalToLogicalPointForPerMonitorDPI;
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsIconic, IsWindowVisible};

    use super::{CaptureOptions, CaptureRegion, MinimizedStrategy, mark_capture_not_attempted};
    use crate::providers::ProviderError;
    use crate::providers::capture_budget::FrameByteBudget;
    use crate::providers::dpi;
    use crate::providers::print_window_worker::{CaptureStage, ProgressCallback};
    use crate::providers::wgc;
    use crate::providers::winrt::NativeCleanupReport;
    use crate::providers::window::{
        BackgroundWakeOutcome, SessionObservation, SessionSnapshot,
        FrameIdentity, TargetIdentity, VisualTarget, visual_target_by_hash,
        wake_shared_window_background, window_rect,
    };
    use crate::types::JsonObject;

    const PW_RENDERFULLCONTENT: PRINT_WINDOW_FLAGS = PRINT_WINDOW_FLAGS(2);
    const MAX_CAPTURE_DIM: u32 = 16_384;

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

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct NormalizedBounds {
        left: i32,
        top: i32,
        width: u32,
        height: u32,
        negative_origin: bool,
        empty: bool,
    }

    fn normalize_capture_bounds(left: i32, top: i32, right: i32, bottom: i32) -> NormalizedBounds {
        let w = (i64::from(right) - i64::from(left)).clamp(0, i64::from(MAX_CAPTURE_DIM)) as u32;
        let h = (i64::from(bottom) - i64::from(top)).clamp(0, i64::from(MAX_CAPTURE_DIM)) as u32;
        NormalizedBounds {
            left,
            top,
            width: w,
            height: h,
            negative_origin: left < 0 || top < 0,
            empty: w == 0 || h == 0,
        }
    }

    fn is_black_frame(rgba: &[u8], width: u32, height: u32) -> bool {
        let bytes = (width as usize).saturating_mul(height as usize).saturating_mul(4);
        let Some(frame) = rgba.get(..bytes) else {
            return true;
        };
        // A fixed sampling stride can miss an entire thin line on a dark background.
        frame.as_chunks::<4>().0.iter().all(|&[r, g, b, _]| r | g | b == 0)
    }

    fn bgra_to_rgba(bgra: &[u8], pixel_count: usize) -> Vec<u8> {
        let count = pixel_count.min(bgra.len() / 4);
        let mut rgba = vec![0u8; count * 4];
        for i in 0..count {
            let idx = i * 4;
            rgba[idx] = bgra[idx + 2];
            rgba[idx + 1] = bgra[idx + 1];
            rgba[idx + 2] = bgra[idx];
            rgba[idx + 3] = 0xff;
        }
        rgba
    }

    /// Normalize a complete target-native DIB to physical outer-window pixels.
    /// Both geometries are validated before allocation; the source covers the entire native DIB.
    fn bgra_to_physical_rgba(
        bgra: &[u8], source: (u32, u32), output: (u32, u32),
    ) -> Vec<u8> {
        if source == output {
            return bgra_to_rgba(bgra, (source.0 as usize) * (source.1 as usize));
        }
        let (source_width, source_height) = (source.0 as usize, source.1 as usize);
        let (width, height) = (output.0 as usize, output.1 as usize);
        let mut rgba = vec![0u8; width * height * 4];
        for y in 0..height {
            let source_row = (y * source_height / height) * source_width;
            for x in 0..width {
                let src = (source_row + x * source_width / width) * 4;
                let dst = (y * width + x) * 4;
                rgba[dst] = bgra[src + 2];
                rgba[dst + 1] = bgra[src + 1];
                rgba[dst + 2] = bgra[src];
                rgba[dst + 3] = 0xff;
            }
        }
        rgba
    }

    pub(crate) fn attach_print_window_source_dimensions(
        payload: &mut JsonObject, source: (u32, u32), output: (u32, u32),
    ) {
        payload.insert("printWindowSourceDimensions".to_string(), json!({
            "width": source.0, "height": source.1,
        }));
        payload.insert("printWindowResampled".to_string(), json!(source != output));
    }

    struct PngWriter<W> {
        writer: W,
        digest: Sha256,
    }

    impl<W: Write> Write for PngWriter<W> {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            let written = self.writer.write(bytes)?;
            self.digest.update(&bytes[..written]);
            Ok(written)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            self.writer.flush()
        }
    }

    struct BoundedPngBuffer {
        bytes: Vec<u8>,
        limit: usize,
        exceeded: bool,
    }

    impl Write for BoundedPngBuffer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if bytes.len() > self.limit.saturating_sub(self.bytes.len()) {
                self.exceeded = true;
                return Err(std::io::Error::other("Encoded PNG exceeds the inline byte budget."));
            }
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
    }

    #[cfg(test)]
    fn write_rgba_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<String, ProviderError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| ProviderError::unavailable(format!("create_dir_all failed: {e}")))?;
        }
        let file = File::create(path)
            .map_err(|e| ProviderError::unavailable(format!("create PNG failed: {e}")))?;
        write_rgba_png_to_file(file, width, height, rgba)
    }

    fn write_rgba_png_to_file(file: File, width: u32, height: u32, rgba: &[u8]) -> Result<String, ProviderError> {
        write_rgba_png_to_writer(file, width, height, rgba)
    }

    fn write_rgba_png_to_writer(writer: impl Write, width: u32, height: u32, rgba: &[u8]) -> Result<String, ProviderError> {
        let mut output = PngWriter { writer, digest: Sha256::new() };
        let writer = BufWriter::new(&mut output);
        let mut encoder = png::Encoder::new(writer, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut png_writer = encoder
            .write_header()
            .map_err(|e| ProviderError::unavailable(format!("PNG header failed: {e}")))?;
        png_writer
            .write_image_data(rgba)
            .map_err(|e| ProviderError::unavailable(format!("PNG write failed: {e}")))?;
        png_writer.finish()
            .map_err(|e| ProviderError::unavailable(format!("PNG finish failed: {e}")))?;
        Ok(format!("{:x}", output.digest.finalize()))
    }

    struct CaptureOutcome {
        png_sha256: String,
        route: &'static str,
        method: &'static str,
        reliable: bool,
        background_safe: bool,
        width: u32,
        height: u32,
        left: i32,
        top: i32,
        warning: Option<&'static str>,
        degraded_reason: Option<&'static str>,
        intrusive_fallback_required: bool,
        capture_progress: JsonObject,
    }

    #[derive(Debug)]
    struct PrintWindowFrame {
        bounds: NormalizedBounds,
        source_dimensions: (u32, u32),
        rgba: Vec<u8>,
        all_black: bool,
        worker: Option<JsonObject>,
    }

    /// In-memory RGBA frame captured from a background window via WGC+D3D11 or PrintWindow.
    #[derive(Debug, Clone)]
    pub struct InMemoryFrame {
        pub route: &'static str,
        pub degraded_reason: Option<&'static str>,
        pub wgc_error: Option<String>,
        pub wgc_runtime_lifetime: Option<&'static str>,
        pub(crate) wgc_cleanup: Option<JsonObject>,
        pub width: u32,
        pub height: u32,
        pub left: i32,
        pub top: i32,
        pub rgba: Vec<u8>,
        pub all_black: bool,
        pub(crate) session_observation: SessionObservation,
        pub(crate) window_minimized_before: Option<bool>,
        pub(crate) window_minimized_after: Option<bool>,
        pub(crate) minimized_strategy: MinimizedStrategy,
        pub(crate) window_wake: Option<BackgroundWakeOutcome>,
        pub(crate) print_window_source_dimensions: Option<(u32, u32)>,
        pub(crate) print_window_worker: Option<JsonObject>,
        pub(crate) frame_byte_budget: Option<FrameByteBudget>,
        pub(crate) capture_cursor: bool,
        pub(crate) wgc_observation: wgc::CaptureObservation,
    }

    impl InMemoryFrame {
        pub(crate) fn composition_time_100ns(&self) -> Option<i64> {
            // PrintWindow may carry timing diagnostics from a rejected WGC frame.
            if self.route == "wgc-d3d11" { self.wgc_observation.composed_100ns } else { None }
        }

        pub(crate) fn predates(&self, baseline: &Self) -> bool {
            self.composition_time_100ns().zip(baseline.composition_time_100ns())
                .is_some_and(|(current, previous)| current < previous)
        }

        fn native_evidence(&self, delivered: bool) -> JsonObject {
            let mut evidence = completed_frame_evidence(
                self.width, self.height, self.rgba.len(), self.route == "print-window", delivered,
                self.frame_byte_budget,
            );
            evidence.insert("route".to_string(), json!(self.route));
            record_wgc_observation(&mut evidence, &self.wgc_observation);
            evidence.insert("allBlackFrame".to_string(), json!(self.all_black));
            evidence.insert("captureReliable".to_string(), json!(!self.all_black));
            if let Some(reason) = self.degraded_reason {
                evidence.insert("degradedReason".to_string(), json!(reason));
            }
            evidence.insert("wgcError".to_string(), json!(self.wgc_error));
            evidence.insert("wgcRuntimeLifetime".to_string(), json!(self.wgc_runtime_lifetime));
            if let Some(cleanup) = &self.wgc_cleanup {
                evidence.insert("wgcCleanup".to_string(), json!(cleanup));
            }
            evidence.insert("intrusiveFallbackRequired".to_string(), json!(false));
            if let Some(source) = self.print_window_source_dimensions {
                attach_print_window_source_dimensions(&mut evidence, source, (self.width, self.height));
            }
            if let Some(worker) = &self.print_window_worker {
                evidence.insert("printWindowWorker".to_string(), json!(worker));
            }
            evidence
        }

        pub(crate) fn capture_evidence(&self) -> JsonObject {
            let mut evidence = self.native_evidence(true);
            attach_capture_context(
                &mut evidence,
                CaptureOptions { minimized_strategy: self.minimized_strategy, capture_cursor: self.capture_cursor },
                self.window_minimized_before, self.window_minimized_after,
                self.session_observation, self.window_wake.as_ref(),
            );
            evidence
        }

        pub(crate) fn attach_capture_evidence(&self, payload: &mut JsonObject) {
            let mut evidence = self.capture_evidence();
            if let Some(route) = evidence.remove("route") {
                evidence.insert("captureRoute".to_string(), route);
            }
            payload.extend(evidence);
        }
    }

    fn completed_frame_evidence(
        width: u32, height: u32, byte_count: usize, print_window_fallback: bool, delivered: bool,
        frame_budget: Option<FrameByteBudget>,
    ) -> JsonObject {
        let mut evidence = JsonObject::new();
        evidence.insert("captureAttempted".to_string(), json!(true));
        evidence.insert("captureProduced".to_string(), json!(true));
        evidence.insert("captureFrameReadbackCompleted".to_string(), json!(true));
        evidence.insert("captureOutputDelivered".to_string(), json!(delivered));
        evidence.insert("printWindowFallbackAttempted".to_string(), json!(print_window_fallback));
        evidence.insert("captureFrameDimensions".to_string(), json!({ "width": width, "height": height }));
        evidence.insert("captureFrameByteCount".to_string(), json!(byte_count));
        evidence.insert("captureFrameByteBudget".to_string(), json!(frame_budget.map(FrameByteBudget::max_bytes)));
        evidence
    }

    fn print_window_frame_evidence(
        frame: &PrintWindowFrame, delivered: bool, frame_budget: FrameByteBudget,
    ) -> JsonObject {
        let mut evidence = completed_frame_evidence(
            frame.bounds.width, frame.bounds.height, frame.rgba.len(), true, delivered,
            Some(frame_budget),
        );
        evidence.insert("allBlackFrame".to_string(), json!(frame.all_black));
        if let Some(worker) = &frame.worker {
            evidence.insert("printWindowWorker".to_string(), json!(worker));
        }
        evidence
    }

    fn capture_failure_progress(
        error: &mut ProviderError, print_window_fallback: bool, frame_budget: FrameByteBudget,
    ) {
        error.payload.entry("captureAttempted".to_string()).or_insert(json!(true));
        let produced = error.payload.get("captureProduced")
            .or_else(|| error.payload.get("printWindowFrameProduced"))
            .cloned().unwrap_or(serde_json::Value::Null);
        error.payload.entry("captureProduced".to_string()).or_insert(produced.clone());
        error.payload.entry("captureFrameReadbackCompleted".to_string()).or_insert(produced);
        error.payload.insert("captureOutputDelivered".to_string(), json!(false));
        error.payload.insert("printWindowFallbackAttempted".to_string(), json!(print_window_fallback));
        error.payload.entry("captureFrameByteBudget".to_string()).or_insert(json!(frame_budget.max_bytes()));
    }

    fn attach_capture_window_state(
        payload: &mut JsonObject, before: Option<bool>, after: Option<bool>,
        strategy: MinimizedStrategy,
    ) {
        payload.insert("windowMinimizedBefore".to_string(), json!(before));
        payload.insert("windowMinimizedAfter".to_string(), json!(after));
        payload.insert("windowStateChanged".to_string(), json!(before.zip(after).map(|(a, b)| a != b)));
        payload.insert("minimizedStrategy".to_string(), json!(strategy.as_str()));
    }

    fn print_window_bounds(outer: dpi::ScreenRect) -> Result<NormalizedBounds, ProviderError> {
        let width = i64::from(outer.right) - i64::from(outer.left);
        let height = i64::from(outer.bottom) - i64::from(outer.top);
        let reason = if width <= 0 || height <= 0 {
            Some("print_window_empty_bounds")
        } else if width > i64::from(MAX_CAPTURE_DIM) || height > i64::from(MAX_CAPTURE_DIM) {
            Some("print_window_bounds_exceed_limit")
        } else {
            None
        };
        if let Some(reason) = reason {
            let mut error = ProviderError::unavailable(format!(
                "PrintWindow requires complete nonempty outer bounds within {MAX_CAPTURE_DIM} pixels per dimension; requested {width}x{height}.",
            ));
            error.payload.insert("route".to_string(), json!("print-window"));
            error.payload.insert("captureStage".to_string(), json!("geometry_validation"));
            error.payload.insert("degradedReason".to_string(), json!(reason));
            error.payload.insert("captureBounds".to_string(), json!({
                "left": outer.left, "top": outer.top, "width": width, "height": height,
            }));
            error.payload.insert("captureDimensionLimit".to_string(), json!(MAX_CAPTURE_DIM));
            error.payload.insert("printWindowFrameProduced".to_string(), json!(false));
            return Err(error);
        }
        Ok(normalize_capture_bounds(outer.left, outer.top, outer.right, outer.bottom))
    }

    fn finish_print_window_dpi_scope(
        scoped: Option<(Result<Option<PrintWindowFrame>, ProviderError>, bool)>,
    ) -> Result<Option<PrintWindowFrame>, ProviderError> {
        let Some((result, restored)) = scoped else {
            let mut error = ProviderError::unavailable("Could not establish the PrintWindow PMv2 calling-thread context.");
            error.payload.insert("route".to_string(), json!("print-window"));
            error.payload.insert("captureStage".to_string(), json!("dpi_scope_enter"));
            error.payload.insert("degradedReason".to_string(), json!("print_window_dpi_context_unavailable"));
            error.payload.insert("dpiContextRestored".to_string(), serde_json::Value::Null);
            error.payload.insert("printWindowFrameProduced".to_string(), json!(false));
            error.payload.insert("captureFrameReadbackCompleted".to_string(), json!(false));
            return Err(error);
        };
        // Only a complete RGBA readback returns Ok(Some(_)). The worker sends errors without pixels.
        let result = result.map_err(|mut error| {
            error.payload.insert("captureFrameReadbackCompleted".to_string(), json!(false));
            error
        });
        if restored {
            return result.map_err(|mut error| {
                error.payload.entry("route".to_string()).or_insert(json!("print-window"));
                error.payload.entry("captureStage".to_string()).or_insert(json!("capture"));
                error.payload.insert("dpiContextRestored".to_string(), json!(true));
                error
            });
        }
        let produced = result.as_ref().ok().map(|frame| frame.is_some());
        let captured_bounds = result.as_ref().ok()
            .and_then(|frame| frame.as_ref()).map(|frame| frame.bounds);
        let source_dimensions = result.as_ref().ok()
            .and_then(|frame| frame.as_ref()).map(|frame| frame.source_dimensions);
        let mut error = match result {
            Err(mut error) => {
                error.payload.entry("captureStage".to_string()).or_insert(json!("capture"));
                error.payload.insert("dpiContextError".to_string(), json!({
                    "code": "print_window_dpi_context_restore_failed",
                    "message": "Could not restore the PrintWindow calling-thread DPI context.",
                }));
                error
            }
            Ok(frame) => {
                let mut error = ProviderError::unavailable("Could not restore the PrintWindow calling-thread DPI context.");
                error.payload.insert("captureFrameReadbackCompleted".to_string(), json!(frame.is_some()));
                error.payload.insert("captureStage".to_string(), json!("dpi_scope_restore"));
                error.payload.insert("degradedReason".to_string(), json!("print_window_dpi_context_restore_failed"));
                error
            }
        };
        error.payload.entry("route".to_string()).or_insert(json!("print-window"));
        if let Some(bounds) = captured_bounds {
            error.payload.entry("captureBounds".to_string()).or_insert(json!({
                "left": bounds.left, "top": bounds.top, "width": bounds.width, "height": bounds.height,
            }));
            if let Some(source) = source_dimensions {
                attach_print_window_source_dimensions(&mut error.payload, source, (bounds.width, bounds.height));
            }
        }
        error.payload.insert("dpiContextRestored".to_string(), json!(false));
        error.payload.entry("printWindowFrameProduced".to_string()).or_insert(json!(produced));
        error.payload.insert("backgroundSafe".to_string(), json!(false));
        Err(error)
    }

    fn capture_via_print_window_rgba(
        target: VisualTarget, frame_budget: FrameByteBudget,
    ) -> Result<PrintWindowFrame, ProviderError> {
        let captured = crate::providers::print_window_worker::capture(target, frame_budget)?;
        let frame = captured.frame;
        let all_black = is_black_frame(&frame.rgba, frame.width, frame.height);
        Ok(PrintWindowFrame {
            bounds: NormalizedBounds {
                left: frame.left, top: frame.top, width: frame.width, height: frame.height,
                negative_origin: frame.left < 0 || frame.top < 0, empty: false,
            },
            source_dimensions: (frame.source_width, frame.source_height),
            rgba: frame.rgba, all_black,
            worker: Some(captured.evidence),
        })
    }

    pub(crate) fn serve_print_window_worker(args: &[String]) -> Result<(), ProviderError> {
        crate::providers::print_window_worker::serve(args, |hwnd, budget, progress| {
            capture_via_print_window_rgba_direct(hwnd, budget, progress).map(|frame| {
                frame.map(|frame| crate::providers::print_window_worker::CapturedFrame {
                    width: frame.bounds.width, height: frame.bounds.height,
                    left: frame.bounds.left, top: frame.bounds.top,
                    source_width: frame.source_dimensions.0,
                    source_height: frame.source_dimensions.1,
                    all_black: frame.all_black, rgba: frame.rgba,
                })
            })
        })
    }

    fn capture_via_print_window_rgba_direct(
        hwnd: HWND, frame_budget: FrameByteBudget, progress: &mut ProgressCallback<'_>,
    ) -> Result<Option<PrintWindowFrame>, ProviderError> {
        finish_print_window_dpi_scope(dpi::with_per_monitor_v2_observed(|| {
            progress(CaptureStage::PhysicalGeometryQuery)?;
            let mut outer = windows::Win32::Foundation::RECT::default();
            unsafe { GetWindowRect(hwnd, &mut outer) }.map_err(|native_error| {
                let mut error = ProviderError::unavailable(format!(
                    "Could not query physical PrintWindow outer bounds: {native_error}",
                ));
                error.payload.insert("captureStage".to_string(), json!("geometry_query"));
                error.payload.insert("degradedReason".to_string(), json!("print_window_geometry_unavailable"));
                error
            })?;
            let bounds = print_window_bounds(dpi::ScreenRect::new(
                outer.left, outer.top, outer.right, outer.bottom,
            ))?;
            let mut native_start = POINT { x: outer.left, y: outer.top };
            let mut native_end = POINT { x: outer.right, y: outer.bottom };
            progress(CaptureStage::NativeGeometryQuery)?;
            if !unsafe { PhysicalToLogicalPointForPerMonitorDPI(Some(hwnd), &mut native_start) }.as_bool()
                || !unsafe { PhysicalToLogicalPointForPerMonitorDPI(Some(hwnd), &mut native_end) }.as_bool()
            {
                let mut error = ProviderError::unavailable("Could not query the PrintWindow target-native outer bounds.");
                error.payload.insert("captureStage".to_string(), json!("native_geometry_query"));
                error.payload.insert("degradedReason".to_string(), json!("print_window_native_geometry_unavailable"));
                error.payload.insert("captureBounds".to_string(), json!({
                    "left": bounds.left, "top": bounds.top, "width": bounds.width, "height": bounds.height,
                }));
                error.payload.insert("printWindowFrameProduced".to_string(), json!(false));
                return Err(error);
            }
            let native_bounds = print_window_bounds(dpi::ScreenRect::new(
                native_start.x, native_start.y, native_end.x, native_end.y,
            )).map_err(|mut error| {
                if let Some(native_bounds) = error.payload.remove("captureBounds") {
                    error.payload.insert("printWindowNativeBounds".to_string(), native_bounds);
                }
                error.payload.insert("captureStage".to_string(), json!("native_geometry_validation"));
                error.payload.insert("captureBounds".to_string(), json!({
                    "left": bounds.left, "top": bounds.top, "width": bounds.width, "height": bounds.height,
                }));
                error
            })?;
            capture_print_window_rgba_in_scope(hwnd, bounds, native_bounds, frame_budget, progress)
                .map_err(|mut error| {
                    error.payload.insert("captureBounds".to_string(), json!({
                        "left": bounds.left, "top": bounds.top, "width": bounds.width, "height": bounds.height,
                    }));
                    error.payload.insert("printWindowSourceDimensions".to_string(), json!({
                        "width": native_bounds.width, "height": native_bounds.height,
                    }));
                    error
                })
        }))
    }

    fn capture_print_window_rgba_in_scope(
        hwnd: HWND, bounds: NormalizedBounds, native_bounds: NormalizedBounds,
        frame_budget: FrameByteBudget, progress: &mut ProgressCallback<'_>,
    ) -> Result<Option<PrintWindowFrame>, ProviderError> {
        // PrintWindow's compositor path can ignore the DC mapping mode and render in the
        // target's native DPI units. Capture that complete extent, then resample explicitly.
        let (width, height) = (native_bounds.width, native_bounds.height);
        for (width, height, stage) in [
            (bounds.width, bounds.height, "print_window_physical_size"),
            (width, height, "print_window_native_size"),
        ] {
            frame_budget.validate(width, height, stage).map_err(|exceeded| {
                let mut error = exceeded.into_provider_error("print-window");
                error.payload.insert("printWindowFrameProduced".to_string(), json!(false));
                error
            })?;
        }
        progress(CaptureStage::FrameAllocation)?;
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
        progress(CaptureStage::PrintWindowCall)?;
        if !unsafe { PrintWindow(hwnd, mem_dc.0, PW_RENDERFULLCONTENT) }.as_bool() {
            return Ok(None);
        }
        progress(CaptureStage::GdiFlush)?;
        if !unsafe { GdiFlush() }.as_bool() {
            let mut error = ProviderError::unavailable("GdiFlush reported a failed PrintWindow batch.");
            error.payload.insert("captureStage".to_string(), json!("gdi_flush"));
            return Err(error);
        }
        progress(CaptureStage::FrameReadback)?;
        let pixel_count = (width as usize).saturating_mul(height as usize);
        let src = unsafe { std::slice::from_raw_parts(bits.cast::<u8>(), pixel_count * 4) };
        let source_dimensions = (width, height);
        let rgba = bgra_to_physical_rgba(src, source_dimensions, (bounds.width, bounds.height));
        let all_black = is_black_frame(&rgba, bounds.width, bounds.height);
        Ok(Some(PrintWindowFrame {
            bounds, source_dimensions, rgba, all_black, worker: None,
        }))
    }

    /// Capture an in-memory RGBA frame from a background window without writing a PNG file.
    /// Prefers WGC + D3D11 and falls back to `PrintWindow(PW_RENDERFULLCONTENT)`.
    pub fn capture_window_rgba(window_handle_hash: &str) -> Result<InMemoryFrame, ProviderError> {
        capture_window_rgba_with_options(window_handle_hash, CaptureOptions::default())
    }

    pub fn capture_window_rgba_with_options(
        window_handle_hash: &str, options: CaptureOptions,
    ) -> Result<InMemoryFrame, ProviderError> {
        capture_bound_frame(window_handle_hash, options, &mut None)
    }

    pub(crate) fn capture_interaction_frame(hash: &str, target: VisualTarget) -> Result<InMemoryFrame, ProviderError> {
        capture_checked_frame(hash, target, FrameByteBudget::default())
    }

    pub(crate) fn capture_checked_frame(
        _hash: &str, target: VisualTarget, frame_budget: FrameByteBudget,
    ) -> Result<InMemoryFrame, ProviderError> {
        let before = SessionSnapshot::capture();
        let options = CaptureOptions::default();
        let minimized = || Some(unsafe { IsIconic(target.0) }.as_bool());
        let minimized_before = minimized();
        let mut wake = None;
        let result = capture_window_rgba_dispatch(target, options, frame_budget, &mut wake);
        let minimized_after = minimized().filter(|_| !lost_frame_target(&result));
        let observation = SessionSnapshot::capture().observation_since(before);
        let result = finish_memory_capture(
            result, options, minimized_before, minimized_after, observation, wake,
        );
        #[cfg(test)]
        tests::notify_capture_completed(_hash, &result);
        result
    }

    #[derive(Default)]
    pub(crate) struct VisualWait {
        target: Option<FrameIdentity>,
        latest_composition: Option<i64>,
    }

    impl VisualWait {
        pub(crate) fn check_frame(&mut self, frame: &InMemoryFrame) -> Result<(), ProviderError> {
            let Some(stamp) = frame.composition_time_100ns() else { return Ok(()) };
            if self.latest_composition.is_some_and(|latest| stamp < latest) {
                let mut evidence = JsonObject::new();
                frame.attach_capture_evidence(&mut evidence);
                evidence.insert("captureOutputDelivered".into(), json!(false));
                evidence.insert("observationCompleted".into(), json!(false));
                evidence.insert("observationStatus".into(), json!("stale_observation"));
                evidence.insert("discardedReason".into(), json!("older_wgc_composition"));
                return Err(ProviderError::new(
                    "stale_observation", "Skipped recognition on an older WGC frame.", evidence,
                ));
            }
            self.latest_composition = Some(stamp);
            Ok(())
        }
    }

    pub(crate) enum VisualCapture<'a> {
        Single,
        Wait(&'a mut VisualWait),
    }

    impl VisualCapture<'_> {
        pub(crate) fn capture(self, hash: &str, options: CaptureOptions) -> Result<InMemoryFrame, ProviderError> {
            match self {
                Self::Single => capture_window_rgba_with_options(hash, options),
                Self::Wait(wait) => {
                    let frame = capture_bound_frame(hash, options, &mut wait.target)?;
                    wait.check_frame(&frame)?;
                    Ok(frame)
                }
            }
        }
    }

    pub(crate) fn capture_bound_frame(
        hash: &str, options: CaptureOptions, expected: &mut Option<FrameIdentity>,
    ) -> Result<InMemoryFrame, ProviderError> {
        let before = SessionSnapshot::capture();
        let mut wake = None;
        let mut minimized_before = None;
        let (result, minimized_after) = checked_frame_sample(expected, || visual_target_by_hash(hash), |(hwnd, owner)| {
            minimized_before = Some(unsafe { IsIconic(hwnd) }.as_bool());
            let result = capture_window_rgba_dispatch((hwnd, owner), options, FrameByteBudget::default(), &mut wake);
            (result, unsafe { IsIconic(hwnd) }.as_bool())
        });
        let observation = SessionSnapshot::capture().observation_since(before);
        let result = finish_memory_capture(result, options, minimized_before, minimized_after, observation, wake);
        #[cfg(test)]
        tests::notify_capture_completed(hash, &result);
        result
    }

    fn checked_frame_sample(
        expected: &mut Option<FrameIdentity>, mut target: impl FnMut() -> Option<VisualTarget>,
        capture: impl FnOnce(VisualTarget) -> (Result<InMemoryFrame, ProviderError>, bool),
    ) -> (Result<InMemoryFrame, ProviderError>, Option<bool>) {
        let baseline = expected.is_none();
        let current = target();
        let (phase, matched, sample) = if let Some(owner) = current.filter(|owner| expected.is_none_or(|e| e == (*owner).into())) {
            let (sample, minimized_after) = capture(owner);
            if lost_frame_target(&sample) {
                return (sample, None);
            }
            let matched = target().map(|after| after == owner);
            if matched == Some(true) {
                if sample.is_ok() {
                    *expected = Some(owner.into());
                }
                return (sample, Some(minimized_after));
            }
            (if baseline { "after_baseline" } else { "after_followup" }, matched, Some(sample))
        } else {
            (if baseline { "before_baseline" } else { "before_followup" }, current.map(|_| false), None)
        };
        let mut payload = JsonObject::new();
        match sample {
            None => mark_capture_not_attempted(&mut payload),
            Some(Ok(frame)) => payload = frame.native_evidence(false),
            Some(Err(error)) => {
                payload = error.payload;
                payload.insert("captureError".into(), json!({"code": error.code, "message": error.message}));
            }
        }
        (Err(frame_identity_error(payload, phase, matched)), None)
    }

    fn lost_frame_target<T>(result: &Result<T, ProviderError>) -> bool {
        result.as_ref().is_err_and(|e| e.payload.contains_key("visualTargetIdentityPhase"))
    }

    pub(crate) fn fallback_identity_error(matched: Option<bool>) -> ProviderError {
        frame_identity_error(JsonObject::new(), "before_fallback", matched)
    }

    pub(crate) fn worker_identity_error(matched: Option<bool>, produced: bool) -> ProviderError {
        let phase = if produced { "worker_after_readback" } else { "worker_before_capture" };
        let mut error = frame_identity_error(JsonObject::new(), phase, matched);
        error.payload.insert("route".into(), json!("print-window"));
        error.payload.insert("captureStage".into(), json!("print_window_worker"));
        for key in ["printWindowFrameProduced", "captureProduced", "captureFrameReadbackCompleted"] {
            error.payload.insert(key.into(), json!(produced));
        }
        for key in ["dispatched", "verified"] {
            error.payload.insert(key.into(), json!(false));
        }
        error
    }

    fn blocked_before_fallback(error: &ProviderError) -> bool {
        error.payload.get("visualTargetIdentityPhase").and_then(serde_json::Value::as_str) == Some("before_fallback")
    }

    fn frame_identity_error(mut payload: JsonObject, phase: &str, matched: Option<bool>) -> ProviderError {
        if let Some(reason) = payload.remove("degradedReason") {
            payload.insert("captureDegradedReason".into(), reason);
        }
        let message = "Frame target identity could not be confirmed.";
        payload.insert("ok".into(), json!(false));
        payload.insert("code".into(), json!("target_not_found"));
        payload.insert("message".into(), json!(message));
        payload.insert("visualTargetIdentityMatched".into(), json!(matched));
        payload.insert("visualTargetIdentityPhase".into(), json!(phase));
        payload.insert("visualTargetIdentityScope".into(), json!("top_level_hwnd_thread_process"));
        payload.insert("degradedReason".into(), json!(if matched.is_some() { "visual_target_identity_changed" } else { "visual_target_identity_unavailable" }));
        payload.insert("backgroundSafe".into(), json!(false));
        payload.insert("captureReliable".into(), json!(false));
        payload.insert("captureOutputDelivered".into(), json!(false));
        ProviderError::new("target_not_found", message, payload)
    }

    fn finish_memory_capture(
        mut result: Result<InMemoryFrame, ProviderError>, options: CaptureOptions,
        minimized_before: Option<bool>, minimized_after: Option<bool>,
        observation: SessionObservation, wake: Option<BackgroundWakeOutcome>,
    ) -> Result<InMemoryFrame, ProviderError> {
        match &mut result {
            Ok(frame) => {
                frame.session_observation = observation;
                frame.window_minimized_before = minimized_before;
                frame.window_minimized_after = minimized_after;
                frame.minimized_strategy = options.minimized_strategy;
                frame.capture_cursor = options.capture_cursor;
                frame.window_wake = wake;
            }
            Err(err) => {
                attach_memory_capture_failure(
                    err, minimized_before, minimized_after, observation, options, wake.as_ref(),
                );
            }
        }
        result
    }

    fn attach_memory_capture_failure(
        error: &mut ProviderError, minimized_before: Option<bool>, minimized_after: Option<bool>,
        observation: SessionObservation, options: CaptureOptions,
        wake: Option<&BackgroundWakeOutcome>,
    ) {
        let route = error.payload.entry("route".to_string()).or_insert(json!("none")).clone();
        error.payload.entry("captureRoute".to_string()).or_insert(route);
        error.payload.insert("captureReliable".to_string(), json!(false));
        error.payload.insert("observationCompleted".to_string(), json!(false));
        error.payload.insert("observationStatus".to_string(), json!("unavailable"));
        error.payload.insert("intrusiveFallbackRequired".to_string(), json!(false));
        attach_capture_context(
            &mut error.payload, options, minimized_before, minimized_after, observation, wake,
        );
    }

    fn capture_preflight_error(reason: &str, message: &str) -> ProviderError {
        let mut error = ProviderError::unavailable(message);
        mark_capture_not_attempted(&mut error.payload);
        error.payload.insert("degradedReason".to_string(), json!(reason));
        error
    }

    fn capture_bounds(hwnd: HWND) -> Result<NormalizedBounds, ProviderError> {
        let rect = dpi::dwm_extended_frame_bounds(hwnd).or_else(|| {
            window_rect(hwnd).map(|r| dpi::ScreenRect::new(r.left, r.top, r.right, r.bottom))
        }).ok_or_else(|| capture_preflight_error("window_geometry_unavailable", "GetWindowRect failed"))?;
        Ok(normalize_capture_bounds(rect.left, rect.top, rect.right, rect.bottom))
    }

    fn require_visible_window(visible: bool) -> Result<(), ProviderError> {
        // IsWindowVisible checks the visibility style, including when another window covers the target.
        if !visible {
            return Err(capture_preflight_error(
                "window_not_visible", "The target no longer reports a visible window before capture.",
            ));
        }
        Ok(())
    }

    fn capture_window_rgba_dispatch(
        target: VisualTarget, options: CaptureOptions, frame_budget: FrameByteBudget,
        wake: &mut Option<BackgroundWakeOutcome>,
    ) -> Result<InMemoryFrame, ProviderError> {
        let (hwnd, owner) = target;
        if prepare_minimized_capture(hwnd, owner, options.minimized_strategy, wake)? {
            let mut payload = JsonObject::new();
            payload.insert("ok".to_string(), json!(false));
            payload.insert("code".to_string(), json!("provider_unavailable"));
            payload.insert("degradedReason".to_string(), json!("minimized_no_frame"));
            mark_capture_not_attempted(&mut payload);
            return Err(ProviderError::new(
                "provider_unavailable",
                "Window is minimized and has no active DWM frame.",
                payload,
            ));
        }
        let bounds = capture_bounds(hwnd)?;
        if bounds.empty {
            return Err(capture_preflight_error("empty_window_bounds", "Window has empty bounds"));
        }
        require_visible_window(unsafe { IsWindowVisible(hwnd) }.as_bool())?;
        let attempt = wgc::capture_window_frame_with_budget(hwnd, options.capture_cursor, frame_budget);
        let result = capture_window_rgba_from_wgc_result(
            target, bounds, attempt.result, attempt.cleanup, frame_budget,
        );
        with_memory_wgc_observation(result, attempt.observation)
    }

    fn with_memory_wgc_observation(
        mut result: Result<InMemoryFrame, ProviderError>, observation: wgc::CaptureObservation,
    ) -> Result<InMemoryFrame, ProviderError> {
        match &mut result {
            Ok(frame) => frame.wgc_observation = observation,
            Err(error) => record_wgc_observation(&mut error.payload, &observation),
        }
        result
    }

    fn validate_wgc_cleanup(
        result: Result<wgc::CapturedFrame, wgc::CaptureError>,
        cleanup: NativeCleanupReport,
        frame_budget: FrameByteBudget,
    ) -> Result<(Result<wgc::CapturedFrame, wgc::CaptureError>, JsonObject), ProviderError> {
        let cleanup_payload = cleanup.payload();
        if !cleanup.has_failure() {
            return Ok((result, cleanup_payload));
        }
        let readback_completed = result.is_ok();
        let mut error = match result {
            Ok(frame) => {
                let mut error = ProviderError::unavailable(
                    "WGC frame readback completed but native cleanup failed; capture output was not delivered.",
                );
                error.payload.insert("captureFrameDimensions".to_string(), json!({
                    "width": frame.width, "height": frame.height,
                }));
                error.payload.insert("captureFrameByteCount".to_string(), json!(frame.rgba.len()));
                error.payload.insert("wgcRuntimeLifetime".to_string(), json!(frame.runtime_lifetime));
                error
            }
            Err(wgc::CaptureError::BudgetExceeded(exceeded)) => {
                exceeded.into_provider_error("wgc-d3d11")
            }
            Err(wgc::CaptureError::Native(message)) => {
                let mut error = ProviderError::unavailable(message.clone());
                error.payload.insert("wgcError".to_string(), json!(message));
                error
            }
        };
        error.payload.insert("route".to_string(), json!("wgc-d3d11"));
        error.payload.insert("wgcCleanup".to_string(), json!(cleanup_payload));
        error.payload.insert("wgcCleanupFailed".to_string(), json!(true));
        error.payload.entry("captureStage".to_string()).or_insert(json!("native_cleanup"));
        error.payload.entry("degradedReason".to_string()).or_insert(json!("wgc_native_cleanup_failed"));
        error.payload.insert("captureAttempted".to_string(), json!(true));
        error.payload.insert("captureProduced".to_string(), json!(readback_completed));
        error.payload.insert("captureFrameReadbackCompleted".to_string(), json!(readback_completed));
        error.payload.insert("captureOutputDelivered".to_string(), json!(false));
        error.payload.insert("captureReliable".to_string(), json!(false));
        error.payload.insert("observationCompleted".to_string(), json!(false));
        error.payload.insert("observationStatus".to_string(), json!("unavailable"));
        error.payload.insert("printWindowFallbackAttempted".to_string(), json!(false));
        error.payload.insert("intrusiveFallbackRequired".to_string(), json!(false));
        error.payload.entry("captureFrameByteBudget".to_string()).or_insert(json!(frame_budget.max_bytes()));
        Err(error)
    }

    fn capture_window_rgba_from_wgc_result(
        target: VisualTarget, bounds: NormalizedBounds, wgc_result: Result<wgc::CapturedFrame, wgc::CaptureError>,
        wgc_cleanup: NativeCleanupReport,
        frame_budget: FrameByteBudget,
    ) -> Result<InMemoryFrame, ProviderError> {
        let (wgc_result, wgc_cleanup) = validate_wgc_cleanup(wgc_result, wgc_cleanup, frame_budget)?;
        let (wgc_error, wgc_black) = match wgc_result {
            Ok(frame) => {
                let all_black = is_black_frame(&frame.rgba, frame.width, frame.height);
                if !all_black {
                    return Ok(InMemoryFrame {
                        route: "wgc-d3d11",
                        degraded_reason: None,
                        wgc_error: None,
                        wgc_runtime_lifetime: Some(frame.runtime_lifetime),
                        wgc_cleanup: Some(wgc_cleanup),
                        width: frame.width,
                        height: frame.height,
                        left: bounds.left,
                        top: bounds.top,
                        rgba: frame.rgba,
                        all_black: false,
                        session_observation: SessionObservation::default(),
                        window_minimized_before: None,
                        window_minimized_after: None,
                        minimized_strategy: MinimizedStrategy::ReportOnly,
                        window_wake: None,
                        print_window_source_dimensions: None,
                        print_window_worker: None,
                        frame_byte_budget: Some(frame_budget),
                        capture_cursor: false, wgc_observation: Default::default(),
                    });
                }
                (Some("WGC returned an all-black frame.".to_string()), true)
            }
            Err(wgc::CaptureError::BudgetExceeded(exceeded)) => {
                let mut error = exceeded.into_provider_error("wgc-d3d11");
                error.payload.insert("wgcCleanup".to_string(), json!(wgc_cleanup));
                capture_failure_progress(&mut error, false, frame_budget);
                return Err(error);
            }
            Err(wgc::CaptureError::Native(err)) => (Some(err), false),
        };
        match capture_via_print_window_rgba(target, frame_budget) {
            Err(error) if blocked_before_fallback(&error) => {
                Err(blocked_fallback(error, wgc_black, wgc_error, wgc_cleanup, frame_budget))
            }
            fallback => finish_print_window_memory(fallback, wgc_black, wgc_error, wgc_cleanup, frame_budget),
        }
    }

    fn finish_print_window_memory(
        fallback: Result<PrintWindowFrame, ProviderError>, wgc_black: bool,
        wgc_error: Option<String>, wgc_cleanup: JsonObject, frame_budget: FrameByteBudget,
    ) -> Result<InMemoryFrame, ProviderError> {
        match fallback {
            Ok(frame) if !frame.all_black => Ok(InMemoryFrame {
                route: "print-window",
                degraded_reason: Some(if wgc_black {
                    "wgc_black_frame_used_print_window"
                } else {
                    "wgc_unavailable_used_print_window"
                }),
                wgc_error,
                wgc_runtime_lifetime: None,
                wgc_cleanup: Some(wgc_cleanup),
                width: frame.bounds.width,
                height: frame.bounds.height,
                left: frame.bounds.left,
                top: frame.bounds.top,
                rgba: frame.rgba,
                all_black: false,
                session_observation: SessionObservation::default(),
                window_minimized_before: None,
                window_minimized_after: None,
                minimized_strategy: MinimizedStrategy::ReportOnly,
                window_wake: None,
                print_window_source_dimensions: Some(frame.source_dimensions),
                print_window_worker: frame.worker,
                frame_byte_budget: Some(frame_budget),
                capture_cursor: false, wgc_observation: Default::default(),
            }),
            other => {
                let mut err = match other {
                    Err(err) => err,
                    Ok(frame) => {
                        let mut err = ProviderError::unavailable("PrintWindow returned an all-black frame.");
                        err.payload.extend(print_window_frame_evidence(&frame, false, frame_budget));
                        attach_print_window_source_dimensions(
                            &mut err.payload, frame.source_dimensions, (frame.bounds.width, frame.bounds.height),
                        );
                        err
                    }
                };
                capture_failure_progress(&mut err, true, frame_budget);
                err.payload.entry("route".to_string()).or_insert(json!("print-window"));
                err.payload.insert("captureReliable".to_string(), json!(false));
                err.payload.entry(
                    "degradedReason".to_string(),
                ).or_insert(json!("background_capture_unavailable_or_black"));
                err.payload.insert("wgcError".to_string(), json!(wgc_error));
                err.payload.insert("wgcCleanup".to_string(), json!(wgc_cleanup));
                Err(err)
            }
        }
    }

    fn blocked_fallback(
        mut error: ProviderError, black: bool, wgc_error: Option<String>, cleanup: JsonObject, budget: FrameByteBudget,
    ) -> ProviderError {
        error.payload.insert("route".into(), json!("wgc-d3d11"));
        error.payload.insert("captureRoute".into(), json!("wgc-d3d11"));
        error.payload.insert("captureProduced".into(), json!(black.then_some(true)));
        error.payload.insert("captureFrameReadbackCompleted".into(), json!(black.then_some(true)));
        error.payload.insert("captureAttempted".into(), json!(true));
        error.payload.insert("wgcError".into(), json!(wgc_error));
        error.payload.insert("wgcCleanup".into(), json!(cleanup));
        capture_failure_progress(&mut error, false, budget);
        error
    }

    enum CaptureDestination<'a> {
        File(&'a Path),
        Memory { png: RefCell<Option<Vec<u8>>>, byte_budget: usize },
    }

    struct CaptureOutput<'a> {
        destination: CaptureDestination<'a>,
        region: Option<CaptureRegion>,
        target_matches: &'a dyn Fn() -> Option<bool>,
        defer_commit: bool,
        pending_path: RefCell<Option<PathBuf>>,
    }

    struct PngFrame {
        bounds: NormalizedBounds,
        all_black: bool,
        sha256: String,
    }

    impl CaptureRegion {
        pub(crate) fn crop_for_recognition(
            self, width: u32, height: u32, rgba: &mut Vec<u8>,
        ) -> Result<(), ProviderError> {
            let frame = NormalizedBounds { left: 0, top: 0, width, height, negative_origin: false, empty: false };
            self.crop(frame, rgba).map_err(|mut err| {
                if err.code == "validation_failed" {
                    err.payload.insert("inputPath".into(), json!("$.query.region"));
                }
                err
            })?;
            if is_black_frame(rgba, self.width, self.height) {
                let mut err = ProviderError::unavailable("Selected recognition region is entirely black.");
                err.payload.insert("degradedReason".into(), json!("recognition_region_black"));
                return Err(err);
            }
            Ok(())
        }

        fn outside(path: &str) -> ProviderError {
            let mut payload = JsonObject::new();
            payload.insert("inputPath".into(), json!(path));
            payload.insert("degradedReason".into(), json!("capture_region_out_of_bounds"));
            ProviderError::new("validation_failed", "Region must fit inside the captured window frame.", payload)
        }

        fn check_frame(self, width: u32, height: u32, len: usize, path: &str) -> Result<(), ProviderError> {
            if self.width == 0 || self.height == 0
                || self.left.checked_add(self.width).is_none_or(|end| end > width)
                || self.top.checked_add(self.height).is_none_or(|end| end > height)
            {
                return Err(Self::outside(path));
            }
            let pixels = (width as usize).checked_mul(height as usize);
            if pixels.and_then(|n| n.checked_mul(4)) != Some(len) {
                return Err(ProviderError::unavailable("Window RGBA length does not match frame dimensions."));
            }
            Ok(())
        }

        pub(crate) fn validate_frame(self, frame: &InMemoryFrame) -> Result<(), ProviderError> {
            self.check_frame(frame.width, frame.height, frame.rgba.len(), "$.query.region")
        }

        pub(crate) fn rows(self, frame: &InMemoryFrame) -> Result<impl Iterator<Item = &[u8]>, ProviderError> {
            self.validate_frame(frame)?;
            let start = self.left as usize * 4;
            let end = start + self.width as usize * 4;
            Ok(frame.rgba.chunks_exact(frame.width as usize * 4)
                .skip(self.top as usize).take(self.height as usize).map(move |row| &row[start..end]))
        }

        fn crop(self, frame: NormalizedBounds, rgba: &mut Vec<u8>) -> Result<NormalizedBounds, ProviderError> {
            self.check_frame(frame.width, frame.height, rgba.len(), "$.region")?;
            let left = frame.left.checked_add_unsigned(self.left).ok_or_else(|| Self::outside("$.region"))?;
            let top = frame.top.checked_add_unsigned(self.top).ok_or_else(|| Self::outside("$.region"))?;
            // Destination rows never start after their source; compact without a second frame allocation.
            let stride = frame.width as usize * 4;
            let row_bytes = self.width as usize * 4;
            for row in 0..self.height as usize {
                let start = (self.top as usize + row) * stride + self.left as usize * 4;
                rgba.copy_within(start..start + row_bytes, row * row_bytes);
            }
            rgba.truncate(row_bytes * self.height as usize);
            Ok(NormalizedBounds {
                left, top, width: self.width, height: self.height,
                negative_origin: left < 0 || top < 0, empty: false,
            })
        }
    }

    impl CaptureOutput<'_> {
        fn write_frame(
            &self, mut bounds: NormalizedBounds, mut all_black: bool,
            rgba: &mut Vec<u8>, progress: &mut JsonObject,
        ) -> Result<PngFrame, ProviderError> {
            if let Some(region) = self.region {
                progress.insert("captureRegion".into(), json!(region));
                bounds = region.crop(bounds, rgba).map_err(|mut err| {
                    err.payload.insert("captureStage".into(), json!("output_region"));
                    err.payload.insert("captureOutputCompleted".into(), json!(false));
                    err
                })?;
                all_black = is_black_frame(rgba, bounds.width, bounds.height);
                progress.insert("allBlackFrame".into(), json!(all_black));
            }
            let sha256 = self.write(bounds.width, bounds.height, rgba)?;
            progress.insert("captureOutputDelivered".into(), json!(true));
            Ok(PngFrame { bounds, all_black, sha256 })
        }

        fn check(&self, phase: &str) -> Result<(), ProviderError> {
            match (self.target_matches)() {
                Some(true) => Ok(()),
                matched => {
                    let mut payload = JsonObject::new();
                    mark_capture_not_attempted(&mut payload);
                    payload.insert("captureOutputCompleted".into(), json!(false));
                    Err(frame_identity_error(payload, phase, matched))
                }
            }
        }

        fn write(&self, width: u32, height: u32, rgba: &[u8]) -> Result<String, ProviderError> {
            self.check("before_output")?;
            self.discard_pending().map_err(|error| {
                ProviderError::unavailable(format!("cleanup previous temporary PNG failed: {error}"))
            })?;
            let path = match &self.destination {
                CaptureDestination::Memory { png, byte_budget } => {
                    let mut buffer = BoundedPngBuffer { bytes: Vec::new(), limit: *byte_budget, exceeded: false };
                    let encoded = write_rgba_png_to_writer(&mut buffer, width, height, rgba);
                    if buffer.exceeded {
                        let mut error = ProviderError::new("budget_exceeded",
                            "Encoded PNG exceeds the inline byte budget.", JsonObject::new());
                        error.payload.insert("captureStage".into(), json!("output_encode"));
                        error.payload.insert("degradedReason".into(), json!("inline_png_budget_exceeded"));
                        error.payload.insert("pngByteBudget".into(), json!(byte_budget));
                        error.payload.insert("captureOutputCompleted".into(), json!(false));
                        return Err(error);
                    }
                    let digest = encoded.map_err(|mut error| {
                        error.payload.insert("captureStage".into(), json!("output_encode"));
                        error.payload.insert("captureOutputCompleted".into(), json!(false));
                        error
                    })?;
                    *png.borrow_mut() = Some(buffer.bytes);
                    return Ok(digest);
                }
                CaptureDestination::File(path) => path,
            };
            let (path, file) = create_capture_temp(path).map_err(|mut error| {
                error.payload.insert("captureStage".into(), json!("output_write"));
                error.payload.insert("degradedReason".into(), json!("capture_output_write_failed"));
                error
            })?;
            *self.pending_path.borrow_mut() = Some(path);
            let digest = write_rgba_png_to_file(file, width, height, rgba).map_err(|mut error| {
                if let Err(cleanup_error) = self.discard_pending() {
                    error.payload.insert("captureTempCleanupError".into(), json!(cleanup_error.to_string()));
                }
                error.payload.insert("captureStage".into(), json!("output_write"));
                error.payload.insert("degradedReason".into(), json!("capture_output_write_failed"));
                error
            })?;
            if !self.defer_commit {
                self.commit()?;
            }
            Ok(digest)
        }

        fn staged_path(&self) -> Option<PathBuf> {
            self.pending_path.borrow().clone()
        }

        fn commit(&self) -> Result<(), ProviderError> {
            let Some(path) = self.staged_path() else { return Ok(()); };
            let CaptureDestination::File(target_path) = &self.destination else { return Ok(()); };
            let source: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            let target: Vec<u16> = target_path.as_os_str().encode_wide().chain(Some(0)).collect();
            // Both paths share a directory. A failed same-volume replacement leaves the old target in place.
            let replaced = unsafe {
                MoveFileExW(
                    windows::core::PCWSTR(source.as_ptr()),
                    windows::core::PCWSTR(target.as_ptr()),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
            };
            if let Err(error) = replaced {
                let cleanup_error = self.discard_pending().err();
                let mut failure = ProviderError::unavailable(format!("replace capture output failed: {error}"));
                failure.payload.insert("captureStage".into(), json!("output_commit"));
                failure.payload.insert("captureOutputCompleted".into(), json!(true));
                failure.payload.insert("captureOutputDelivered".into(), json!(false));
                failure.payload.insert("degradedReason".into(), json!("capture_output_commit_failed"));
                if let Some(cleanup_error) = cleanup_error {
                    failure.payload.insert("captureTempCleanupError".into(), json!(cleanup_error.to_string()));
                }
                return Err(failure);
            }
            self.pending_path.borrow_mut().take();
            Ok(())
        }

        fn discard_pending(&self) -> Result<(), std::io::Error> {
            if let CaptureDestination::Memory { png, .. } = &self.destination {
                png.borrow_mut().take();
            }
            let Some(path) = self.staged_path() else { return Ok(()); };
            if let Err(error) = fs::remove_file(path)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                return Err(error);
            }
            self.pending_path.borrow_mut().take();
            Ok(())
        }

        fn metadata(&self, progress: JsonObject) -> Result<JsonObject, ProviderError> {
            match &self.destination {
                CaptureDestination::File(path) => {
                    let staged = self.staged_path().unwrap_or_else(|| path.to_path_buf());
                    let mut payload = read_png_metadata(&staged, progress)?;
                    payload.insert("path".into(), json!(path.display().to_string()));
                    Ok(payload)
                }
                CaptureDestination::Memory { png, .. } => {
                    let mut payload = progress;
                    let stored = png.borrow();
                    let bytes = stored.as_ref().ok_or_else(|| ProviderError::unavailable("Memory PNG output was not prepared."))?;
                    payload.insert("bytes".into(), json!(bytes.len()));
                    payload.insert("captureOutputCompleted".into(), json!(true));
                    mark_memory_output(&mut payload);
                    Ok(payload)
                }
            }
        }
    }

    fn mark_memory_output(payload: &mut JsonObject) {
        payload.remove("path");
        payload.insert("fileSaved".into(), json!(false));
        payload.insert("saveFileRequested".into(), json!(false));
        payload.insert("pngSource".into(), json!("memory"));
    }

    impl Drop for CaptureOutput<'_> {
        fn drop(&mut self) {
            if let Some(path) = self.pending_path.get_mut().take() {
                let _ = fs::remove_file(path);
            }
        }
    }

    fn create_capture_temp(target: &Path) -> Result<(PathBuf, File), ProviderError> {
        if let Some(parent) = target.parent().filter(|parent| !parent.as_os_str().is_empty()) {
            fs::create_dir_all(parent)
                .map_err(|e| ProviderError::unavailable(format!("create_dir_all failed: {e}")))?;
        }
        let parent = target.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
        let trace = crate::result::trace_id();
        for attempt in 0..16 {
            let path = parent.join(format!(".wcm-capture-{trace}.{attempt}.tmp"));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => return Ok((path, file)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(ProviderError::unavailable(format!("create temporary PNG failed: {error}"))),
            }
        }
        Err(ProviderError::unavailable("Could not allocate a unique temporary PNG path"))
    }

    fn capture_window_background(
        target: VisualTarget,
        bounds: NormalizedBounds,
        capture_cursor: bool,
        output: &CaptureOutput<'_>,
    ) -> Result<CaptureOutcome, ProviderError> {
        output.check("before_capture")?;
        let frame_budget = FrameByteBudget::default();
        let attempt = wgc::capture_window_frame_with_budget(target.0, capture_cursor, frame_budget);
        let result = capture_window_background_from_wgc_result(
            target, bounds, output, attempt.result, attempt.cleanup, frame_budget,
        );
        with_wgc_observation(result, attempt.observation)
    }

    fn with_wgc_observation(
        mut result: Result<CaptureOutcome, ProviderError>, observation: wgc::CaptureObservation,
    ) -> Result<CaptureOutcome, ProviderError> {
        let progress = match &mut result {
            Ok(outcome) => &mut outcome.capture_progress,
            Err(error) => &mut error.payload,
        };
        record_wgc_observation(progress, &observation);
        result
    }

    fn record_wgc_observation(progress: &mut JsonObject, observation: &wgc::CaptureObservation) {
        if let Some(timing) = &observation.frame_timing {
            progress.insert("wgcFrameTiming".to_string(), timing.clone());
        }
        let setting = observation.cursor_setting.as_ref();
        progress.insert("wgcCursorSettingAcknowledged".to_string(), json!(setting.map(Result::is_ok)));
        if let Some(Err(message)) = setting {
            progress.insert("wgcCursorSettingError".to_string(), json!(message));
        }
    }

    fn capture_window_background_from_wgc_result(
        target: VisualTarget, bounds: NormalizedBounds, output: &CaptureOutput<'_>,
        wgc_result: Result<wgc::CapturedFrame, wgc::CaptureError>,
        wgc_cleanup: NativeCleanupReport,
        frame_budget: FrameByteBudget,
    ) -> Result<CaptureOutcome, ProviderError> {
        let (wgc_result, wgc_cleanup) = validate_wgc_cleanup(wgc_result, wgc_cleanup, frame_budget)?;
        // 1. Primary path: Windows 11 WGC + D3D11 hardware-accelerated background capture.
        let (wgc_error, wgc_returned_black) = match wgc_result {
            Ok(mut frame) => {
                let all_black = is_black_frame(&frame.rgba, frame.width, frame.height);
                if !all_black || (frame.width <= 1 && frame.height <= 1) {
                    let mut progress = {
                        let mut progress = completed_frame_evidence(
                            frame.width, frame.height, frame.rgba.len(), false, false,
                            Some(frame_budget),
                        );
                        progress.insert("allBlackFrame".to_string(), json!(all_black));
                        progress.insert("wgcBorderDisabled".into(), json!(frame.border_disabled));
                        progress.insert("wgcCursorDisabled".into(), json!(frame.cursor_disabled));
                        progress.insert("d3dDriver".into(), json!(frame.driver_kind));
                        progress.insert("wgcRuntimeLifetime".into(), json!(frame.runtime_lifetime));
                        progress.insert("wgcCleanup".into(), json!(wgc_cleanup));
                        progress
                    };
                    let captured = NormalizedBounds { width: frame.width, height: frame.height, ..bounds };
                    let png = output.write_frame(captured, all_black, &mut frame.rgba, &mut progress)
                        .map_err(|mut err| {
                            err.payload.extend(std::mem::take(&mut progress));
                            err.payload.insert("route".to_string(), json!("wgc-d3d11"));
                            err.payload.insert("captureRoute".to_string(), json!("wgc-d3d11"));
                            err
                        })?;
                    return Ok(CaptureOutcome {
                        png_sha256: png.sha256,
                        route: "wgc-d3d11",
                        method: "wgc-d3d11-capture",
                        reliable: !png.all_black,
                        background_safe: true,
                        width: png.bounds.width,
                        height: png.bounds.height,
                        left: png.bounds.left,
                        top: png.bounds.top,
                        warning: png.all_black.then_some("blank_or_black_frame_detected"),
                        degraded_reason: png.all_black.then_some(if output.region.is_some() {
                            "capture_region_black"
                        } else { "wgc_black_frame" }),
                        intrusive_fallback_required: false,
                        capture_progress: progress,
                    });
                }
                (Some("WGC returned an all-black frame.".to_string()), true)
            }
            Err(wgc::CaptureError::BudgetExceeded(exceeded)) => {
                let mut error = exceeded.into_provider_error("wgc-d3d11");
                error.payload.insert("wgcCleanup".to_string(), json!(wgc_cleanup));
                capture_failure_progress(&mut error, false, frame_budget);
                return Err(error);
            }
            Err(wgc::CaptureError::Native(err)) => (Some(err), false),
        };

        // 2. Lightweight background fallback: PrintWindow(PW_RENDERFULLCONTENT).
        // Never silently fall back to screen-copy BitBlt which could capture unrelated windows.
        let print_frame = output.check("before_fallback")
            .and_then(|()| capture_via_print_window_rgba(target, frame_budget))
            .map_err(|mut err| {
                if blocked_before_fallback(&err) {
                    err.payload.insert("captureOutputCompleted".into(), json!(false));
                    return blocked_fallback(err, wgc_returned_black, wgc_error.clone(), wgc_cleanup.clone(), frame_budget);
                }
                capture_failure_progress(&mut err, true, frame_budget);
                err.payload.insert("route".to_string(), json!("print-window"));
                err.payload.insert("wgcError".to_string(), json!(wgc_error));
                err.payload.insert("wgcCleanup".to_string(), json!(wgc_cleanup));
                err.payload.entry("degradedReason".to_string()).or_insert(json!("print_window_capture_failed"));
                err
            })?;
        write_print_window_frame(output, print_frame, wgc_returned_black, wgc_error, wgc_cleanup, frame_budget)
    }

    fn write_print_window_frame(
        output: &CaptureOutput<'_>, mut frame: PrintWindowFrame, wgc_returned_black: bool,
        wgc_error: Option<String>, wgc_cleanup: JsonObject, frame_budget: FrameByteBudget,
    ) -> Result<CaptureOutcome, ProviderError> {
        let mut capture_progress = print_window_frame_evidence(&frame, false, frame_budget);
        attach_print_window_source_dimensions(
            &mut capture_progress, frame.source_dimensions, (frame.bounds.width, frame.bounds.height),
        );
        let png = output.write_frame(frame.bounds, frame.all_black, &mut frame.rgba, &mut capture_progress)
            .map_err(|mut error| {
                error.payload.extend(std::mem::take(&mut capture_progress));
                error.payload.insert("route".to_string(), json!("print-window"));
                error.payload.insert("captureRoute".to_string(), json!("print-window"));
                error.payload.insert("wgcError".to_string(), json!(wgc_error));
                error.payload.insert("wgcCleanup".to_string(), json!(wgc_cleanup));
                error.payload.insert("captureBounds".to_string(), json!({
                    "left": frame.bounds.left, "top": frame.bounds.top,
                    "width": frame.bounds.width, "height": frame.bounds.height,
                }));
                error.payload.insert("printWindowFrameProduced".to_string(), json!(true));
                error
            })?;
        let degraded = if png.all_black && !frame.all_black {
            "capture_region_black"
        } else if frame.all_black {
            "background_capture_unavailable_or_black"
        } else if wgc_returned_black {
            "wgc_black_frame_used_print_window"
        } else {
            "wgc_unavailable_used_print_window"
        };
        capture_progress.insert("wgcCleanup".into(), serde_json::Value::Object(wgc_cleanup));
        if let Some(message) = wgc_error {
            capture_progress.insert("wgcError".into(), serde_json::Value::String(message));
        }
        Ok(CaptureOutcome {
            png_sha256: png.sha256,
            route: "print-window",
            method: "print-window-render-full-content",
            reliable: !png.all_black,
            background_safe: true,
            width: png.bounds.width,
            height: png.bounds.height,
            left: png.bounds.left,
            top: png.bounds.top,
            warning: Some(if png.all_black { "blank_or_black_frame_detected" } else { degraded }),
            degraded_reason: Some(degraded),
            intrusive_fallback_required: frame.all_black,
            capture_progress,
        })
    }

    pub fn screenshot_capture(
        window_handle_hash: &str,
        output_path: &Path,
    ) -> Result<JsonObject, ProviderError> {
        screenshot_capture_with_options(window_handle_hash, output_path, CaptureOptions::default())
    }

    pub fn screenshot_capture_with_options(
        window_handle_hash: &str,
        output_path: &Path,
        options: CaptureOptions,
    ) -> Result<JsonObject, ProviderError> {
        screenshot_capture_with_region(window_handle_hash, output_path, options, None)
    }

    pub(crate) fn screenshot_capture_with_region(
        window_handle_hash: &str, output_path: &Path, options: CaptureOptions,
        region: Option<CaptureRegion>,
    ) -> Result<JsonObject, ProviderError> {
        capture_to_output(window_handle_hash, options, region, CaptureDestination::File(output_path)).0
    }

    pub(crate) fn screenshot_capture_in_memory_with_region(
        window_handle_hash: &str, options: CaptureOptions, region: Option<CaptureRegion>,
    ) -> Result<(JsonObject, Vec<u8>), ProviderError> {
        let (result, bytes) = capture_to_output(window_handle_hash, options, region,
            CaptureDestination::Memory {
                png: RefCell::new(None), byte_budget: crate::providers::capture_budget::MAX_PNG_BYTES,
            });
        let mut payload = result?;
        let bytes = bytes.ok_or_else(|| {
            let mut error = ProviderError::unavailable("Memory PNG output was not delivered after final capture checks.");
            mark_memory_output(&mut error.payload);
            error
        })?;
        mark_memory_output(&mut payload);
        Ok((payload, bytes))
    }

    fn capture_to_output(
        window_handle_hash: &str, options: CaptureOptions, region: Option<CaptureRegion>,
        destination: CaptureDestination<'_>,
    ) -> (Result<JsonObject, ProviderError>, Option<Vec<u8>>) {
        let before = SessionSnapshot::capture();
        let target = visual_target_by_hash(window_handle_hash);
        let minimized = || target.map(|(hwnd, _)| unsafe { IsIconic(hwnd) }.as_bool());
        let minimized_before = minimized();
        let mut wake = None;
        let output = CaptureOutput {
            destination,
            region,
            target_matches: &|| visual_target_by_hash(window_handle_hash).map(|current| Some(current) == target),
            defer_commit: true,
            pending_path: RefCell::new(None),
        };
        let result = screenshot_capture_impl(window_handle_hash, target, &output, options, &mut wake);
        let (result, minimized_after) = if target.is_some() {
            check_file_sample(result, minimized(), &output)
        } else {
            (result, None)
        };
        let observation = SessionSnapshot::capture().observation_since(before);
        let result = finish_file_capture(result, options, minimized_before, minimized_after, observation, wake);
        take_output_bytes(result, &output)
    }

    fn take_output_bytes(
        mut result: Result<JsonObject, ProviderError>, output: &CaptureOutput<'_>,
    ) -> (Result<JsonObject, ProviderError>, Option<Vec<u8>>) {
        let CaptureDestination::Memory { png, .. } = &output.destination else { return (result, None); };
        let bytes = png.borrow_mut().take();
        match &mut result {
            Ok(payload) => {
                mark_memory_output(payload);
                (result, bytes)
            }
            Err(error) => {
                mark_memory_output(&mut error.payload);
                (result, None)
            }
        }
    }

    fn check_file_sample(
        mut result: Result<JsonObject, ProviderError>, minimized: Option<bool>, output: &CaptureOutput<'_>,
    ) -> (Result<JsonObject, ProviderError>, Option<bool>) {
        let minimized_unavailable = minimized.is_none();
        let identity_failed = lost_frame_target(&result);
        if minimized_unavailable || identity_failed {
            let cleanup_error = output.discard_pending().err();
            if minimized_unavailable && !identity_failed {
                let payload = match result {
                    Ok(mut payload) => {
                        payload.remove("pngSha256");
                        payload
                    }
                    Err(mut error) => {
                        error.payload.insert(
                            "captureError".into(),
                            json!({"code": error.code, "message": error.message}),
                        );
                        error.payload
                    }
                };
                let mut error = frame_identity_error(payload, "after_capture", None);
                if let Some(cleanup_error) = cleanup_error {
                    error.payload.insert("captureTempCleanupError".into(), json!(cleanup_error.to_string()));
                }
                return (Err(error), None);
            }
            if let Some(cleanup_error) = cleanup_error
                && let Err(error) = &mut result
            {
                error.payload.insert("captureTempCleanupError".into(), json!(cleanup_error.to_string()));
            }
            return (result, None);
        }
        let matched = (output.target_matches)();
        if matched == Some(true) {
            return match result {
                Ok(mut payload) => match output.commit() {
                    Ok(()) => (Ok(payload), minimized),
                    Err(mut error) => {
                        payload.remove("pngSha256");
                        error.payload.extend(payload);
                        error.payload.insert("ok".into(), json!(false));
                        error.payload.insert("code".into(), json!(error.code));
                        error.payload.insert("message".into(), json!(error.message));
                        error.payload.insert("captureStage".into(), json!("output_commit"));
                        error.payload.insert("captureOutputCompleted".into(), json!(true));
                        error.payload.insert("captureOutputDelivered".into(), json!(false));
                        error.payload.insert("degradedReason".into(), json!("capture_output_commit_failed"));
                        (Err(error), minimized)
                    }
                },
                Err(mut error) => {
                    if let Err(cleanup_error) = output.discard_pending() {
                        error.payload.insert("captureTempCleanupError".into(), json!(cleanup_error.to_string()));
                    }
                    (Err(error), minimized)
                }
            };
        }
        let cleanup_error = output.discard_pending().err();
        let payload = match result {
            Ok(mut payload) => {
                payload.remove("pngSha256");
                payload
            }
            Err(mut error) => {
                error.payload.insert("captureError".into(), json!({"code": error.code, "message": error.message}));
                error.payload
            }
        };
        let mut error = frame_identity_error(payload, "after_capture", matched);
        if let Some(cleanup_error) = cleanup_error {
            error.payload.insert("captureTempCleanupError".into(), json!(cleanup_error.to_string()));
        }
        (Err(error), None)
    }

    fn finish_file_capture(
        mut result: Result<JsonObject, ProviderError>,
        options: CaptureOptions,
        minimized_before: Option<bool>,
        minimized_after: Option<bool>,
        observation: SessionObservation,
        wake: Option<BackgroundWakeOutcome>,
    ) -> Result<JsonObject, ProviderError> {
        let payload = match &mut result {
            Ok(payload) => payload,
            Err(err) => &mut err.payload,
        };
        // A single screenshot does not dispatch an input action or compare two frames.
        payload.insert("dispatched".to_string(), json!(false));
        payload.insert("visualChangeObserved".to_string(), serde_json::Value::Null);
        payload.insert("verified".to_string(), json!(false));
        attach_capture_context(
            payload, options, minimized_before, minimized_after, observation, wake.as_ref(),
        );
        let route = payload["route"].clone();
        payload.entry("captureRoute".to_string()).or_insert(route);
        if payload.get("captureReliable") == Some(&json!(false)) {
            payload.insert("observationCompleted".to_string(), json!(false));
            payload.insert("observationStatus".to_string(), json!("unavailable"));
        }
        result
    }

    fn attach_capture_context(
        payload: &mut JsonObject, options: CaptureOptions,
        minimized_before: Option<bool>, minimized_after: Option<bool>,
        observation: SessionObservation, wake: Option<&BackgroundWakeOutcome>,
    ) {
        payload.insert("captureCursorRequested".to_string(), json!(options.capture_cursor));
        payload.entry("wgcCursorSettingAcknowledged".to_string()).or_insert(serde_json::Value::Null);
        payload.entry("route".to_string()).or_insert(json!("none"));
        payload.entry("captureReliable".to_string()).or_insert(json!(false));
        payload.entry("intrusiveFallbackRequired".to_string()).or_insert(json!(false));
        payload.entry("wokeFromMinimized".to_string()).or_insert(json!(false));
        payload.entry("minimizedWakeAttempted".to_string()).or_insert(json!(false));
        payload.entry("minimizedWakeApplied".to_string()).or_insert(json!(false));
        let minimized_after = if let Some(wake) = wake {
            wake.attach(payload);
            wake.trusted_final_sample(minimized_after)
        } else { minimized_after };
        // An applied wake is historical evidence; the target can change again
        // during capture. Missing final samples must not fabricate no change.
        attach_capture_window_state(
            payload, minimized_before, minimized_after, options.minimized_strategy,
        );
        let route_safe = payload.get("backgroundSafe").and_then(serde_json::Value::as_bool)
            .unwrap_or(true)
            && wake.is_none_or(BackgroundWakeOutcome::safe_to_continue);
        observation.attach(payload, route_safe);
    }

    fn prepare_minimized_capture(
        hwnd: HWND, bound: TargetIdentity, strategy: MinimizedStrategy, wake_outcome: &mut Option<BackgroundWakeOutcome>,
    ) -> Result<bool, ProviderError> {
        let minimized = unsafe { IsIconic(hwnd) }.as_bool();
        if !minimized || strategy == MinimizedStrategy::ReportOnly {
            return Ok(minimized);
        }
        let wake = wake_outcome.insert(wake_shared_window_background(hwnd, Some(bound)));
        require_safe_wake(wake)?;
        Ok(false)
    }

    fn require_safe_wake(wake: &BackgroundWakeOutcome) -> Result<(), ProviderError> {
        if !wake.safe_to_continue() {
            let mut error = ProviderError::unavailable(
                "Background wake could not confirm target identity, restoration, bottom placement and unchanged foreground and cursor samples.",
            );
            error.payload.insert("route".to_string(), json!("none"));
            error.payload.insert("captureReliable".to_string(), json!(false));
            error.payload.insert("backgroundSafe".to_string(), json!(false));
            error.payload.insert("degradedReason".to_string(), json!("minimized_wake_failed"));
            error.payload.insert("intrusiveFallbackRequired".to_string(), json!(false));
            mark_capture_not_attempted(&mut error.payload);
            return Err(error);
        }
        Ok(())
    }

    fn write_placeholder_png(
        output: &CaptureOutput<'_>, progress: &mut JsonObject, reason: &'static str,
    ) -> Result<String, ProviderError> {
        progress.insert("allBlackFrame".to_string(), serde_json::Value::Null);
        let result = if let Some(region) = output.region {
            progress.insert("captureRegion".into(), json!(region));
            progress.insert("degradedReason".into(), json!("capture_region_no_frame"));
            Err(ProviderError::unavailable("A region requires a real window frame, not a placeholder."))
        } else {
            output.write(1, 1, &[0; 4])
        };
        result.map_err(|mut error| {
            error.payload.extend(progress.clone());
            error.payload.insert("route".to_string(), json!("none"));
            error.payload.insert("captureOutputCompleted".to_string(), json!(false));
            error.payload.insert("pngPlaceholderReason".to_string(), json!(reason));
            error
        })
    }

    fn record_png_output(progress: &mut JsonObject, width: u32, height: u32) {
        // A real frame can also be 1x1 or completely black.
        let placeholder = progress.get("captureProduced") == Some(&json!(false));
        let (width, height) = if placeholder { (1, 1) } else { (width, height) };
        progress.insert("pngPlaceholder".to_string(), json!(placeholder));
        progress.insert("pngDimensions".to_string(), json!({ "width": width, "height": height }));
    }

    fn read_png_metadata(path: &Path, mut progress: JsonObject) -> Result<JsonObject, ProviderError> {
        progress.insert("captureOutputCompleted".into(), json!(true));
        match fs::metadata(path) {
            Ok(metadata) => {
                progress.insert("bytes".into(), json!(metadata.len()));
                Ok(progress)
            }
            Err(err) => {
                let mut error = ProviderError::unavailable(format!("Read captured PNG metadata failed: {err}"));
                progress.insert("captureStage".into(), json!("output_metadata"));
                progress.insert("captureOutputDelivered".into(), json!(false));
                error.payload.extend(progress);
                Err(error)
            }
        }
    }

    fn file_window_state(minimized: bool, visible: bool) -> &'static str {
        match (minimized, visible) {
            (true, _) => "minimized",
            (false, true) => "visible",
            (false, false) => "hidden",
        }
    }

    fn screenshot_capture_impl(
        window_handle_hash: &str,
        target: Option<VisualTarget>,
        output: &CaptureOutput<'_>,
        options: CaptureOptions,
        wake_outcome: &mut Option<BackgroundWakeOutcome>,
    ) -> Result<JsonObject, ProviderError> {
        let minimized_strategy = options.minimized_strategy;
        let dpi_awareness = "per_monitor_v2_scoped";
        let Some((hwnd, owner)) = target else {
            let mut payload = JsonObject::new();
            payload.insert("ok".to_string(), json!(false));
            payload.insert("provider".to_string(), json!("windows-rust"));
            payload.insert("mode".to_string(), json!("rust-win32"));
            payload.insert("route".to_string(), json!("none"));
            payload.insert("code".to_string(), json!("target_not_found"));
            payload.insert(
                "message".to_string(),
                json!("windowHandleHash did not match a current top-level window."),
            );
            payload.insert("captureMethod".to_string(), json!("none"));
            payload.insert("captureReliable".to_string(), json!(false));
            payload.insert("backgroundSafe".to_string(), json!(true));
            payload.insert("degradedReason".to_string(), json!("target_not_found"));
            payload.insert("intrusiveFallbackRequired".to_string(), json!(false));
            payload.insert("fallbackRequired".to_string(), json!(true));
            payload.insert("windowHandleHash".to_string(), json!(window_handle_hash));
            payload.insert("windowsStatus".to_string(), json!("available"));
            mark_capture_not_attempted(&mut payload);
            return Err(ProviderError::new(
                "target_not_found",
                "windowHandleHash did not match a current top-level window.",
                payload,
            ));
        };

        let minimized = prepare_minimized_capture(hwnd, owner, minimized_strategy, wake_outcome)?;
        let minimized_wake_applied = wake_outcome.as_ref().is_some_and(|wake| wake.applied);
        let wake_foreground_preserved = wake_outcome.as_ref()
            .is_none_or(|wake| wake.foreground_preserved == Some(true));

        let bounds = capture_bounds(hwnd)?;
        let window_dpi = dpi::window_dpi(hwnd);
        let visible = unsafe { IsWindowVisible(hwnd) }.as_bool();
        let window_state = file_window_state(minimized, visible);
        let retain_state = |mut error: ProviderError| {
            error.payload.insert("windowState".to_string(), json!(window_state));
            error
        };
        let mut capture_left = bounds.left;
        let mut capture_top = bounds.top;

        let mut capture_progress = JsonObject::new();
        mark_capture_not_attempted(&mut capture_progress);

        let (
            png_sha256,
            route,
            capture_method,
            capture_reliable,
            background_safe,
            cap_w,
            cap_h,
            warning,
            degraded_reason,
            intrusive_fallback_required,
        ) = if minimized {
            (
                write_placeholder_png(output, &mut capture_progress, "minimized_no_frame").map_err(retain_state)?,
                "none",
                "minimized-window-metadata-only",
                false,
                wake_foreground_preserved,
                bounds.width,
                bounds.height,
                Some("window_is_minimized"),
                Some("minimized_no_frame"),
                false,
            )
        } else if bounds.empty {
            (
                write_placeholder_png(output, &mut capture_progress, "empty_window_bounds").map_err(retain_state)?,
                "none",
                "empty-window-bounds",
                false,
                wake_foreground_preserved,
                0,
                0,
                Some("window_has_empty_bounds"),
                Some("empty_window_bounds"),
                false,
            )
        } else {
            require_visible_window(visible).map_err(retain_state)?;
            let outcome = capture_window_background(
                (hwnd, owner),
                bounds,
                options.capture_cursor,
                output,
            ).map_err(retain_state)?;
            capture_progress = outcome.capture_progress;
            capture_left = outcome.left;
            capture_top = outcome.top;
            (
                outcome.png_sha256,
                outcome.route,
                outcome.method,
                outcome.reliable,
                outcome.background_safe && wake_foreground_preserved,
                outcome.width,
                outcome.height,
                outcome.warning,
                outcome.degraded_reason,
                outcome.intrusive_fallback_required,
            )
        };

        record_png_output(&mut capture_progress, cap_w, cap_h);
        capture_progress.insert("windowState".to_string(), json!(window_state));
        capture_progress.insert("route".to_string(), json!(route));
        capture_progress.insert("captureRoute".to_string(), json!(route));
        capture_progress.insert("captureMethod".to_string(), json!(capture_method));
        if let Some(reason) = degraded_reason {
            capture_progress.insert("degradedReason".to_string(), json!(reason));
        }
        let mut out = output.metadata(capture_progress)?;
        out.insert("ok".to_string(), json!(true));
        out.insert("provider".to_string(), json!("windows-rust"));
        out.insert("mode".to_string(), json!("rust-win32"));
        out.insert("pngSha256".into(), json!(png_sha256));
        out.insert("width".to_string(), json!(cap_w));
        out.insert("height".to_string(), json!(cap_h));
        out.insert("left".to_string(), json!(capture_left));
        out.insert("top".to_string(), json!(capture_top));
        out.insert("negativeOrigin".to_string(), json!(capture_left < 0 || capture_top < 0));
        out.insert("dpi".to_string(), json!(window_dpi));
        out.insert("dpiScale".to_string(), json!(dpi::dpi_scale(window_dpi)));
        out.insert("dpiAwareness".to_string(), json!(dpi_awareness));
        if let Some(warn) = warning {
            out.insert("captureWarning".to_string(), json!(warn));
        }
        out.insert("captureReliable".to_string(), json!(capture_reliable));
        out.insert("backgroundSafe".to_string(), json!(background_safe));
        out.insert("windowStateChanged".to_string(), json!(minimized_wake_applied));
        out.insert("wokeFromMinimized".to_string(), json!(minimized_wake_applied));
        out.insert(
            "intrusiveFallbackRequired".to_string(),
            json!(intrusive_fallback_required),
        );
        out.insert("fallbackRequired".to_string(), json!(!capture_reliable));
        out.insert(
            "minimizedStrategy".to_string(),
            json!(minimized_strategy.as_str()),
        );
        if minimized_wake_applied {
            out.insert("minimizedWakeApplied".to_string(), json!(true));
        }
        out.insert("windowHandleHash".to_string(), json!(window_handle_hash));
        out.insert("windowsStatus".to_string(), json!("available"));
        Ok(out)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::time::Duration;

        include!("screenshot_win32_tests.rs");

        fn stable_output(path: &Path) -> CaptureOutput<'_> {
            CaptureOutput { destination: CaptureDestination::File(path), region: None, target_matches: &|| Some(true), defer_commit: false, pending_path: RefCell::new(None) }
        }

        fn memory_output(
            byte_budget: usize, region: Option<CaptureRegion>, target_matches: &dyn Fn() -> Option<bool>,
        ) -> CaptureOutput<'_> {
            CaptureOutput {
                destination: CaptureDestination::Memory { png: RefCell::new(None), byte_budget },
                region, target_matches, defer_commit: true, pending_path: RefCell::new(None),
            }
        }

        #[test]
        fn memory_png_crops_and_delivers_matching_metadata_without_file_staging() {
            let output = memory_output(1024, Some(CaptureRegion { left: 1, top: 0, width: 1, height: 2 }), &|| Some(true));
            let mut rgba = vec![1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255];
            let mut progress = JsonObject::new();
            let frame = output.write_frame(normalize_capture_bounds(-5, 7, -3, 9), false, &mut rgba, &mut progress).unwrap();
            assert_eq!((frame.bounds.left, frame.bounds.top, frame.bounds.width, frame.bounds.height), (-4, 7, 1, 2));
            assert!(!frame.all_black);
            let mut receipt = output.metadata(progress).unwrap();
            receipt.insert("pngSha256".into(), json!(frame.sha256));
            assert!(output.staged_path().is_none());
            let (result, state) = check_file_sample(Ok(receipt), Some(false), &output);
            assert_eq!(state, Some(false));
            let (result, bytes) = take_output_bytes(result, &output);
            let receipt = result.unwrap();
            let bytes = bytes.unwrap();
            assert_eq!(receipt["bytes"], bytes.len());
            assert_eq!(receipt["pngSha256"], format!("{:x}", Sha256::digest(&bytes)));
            assert_eq!(receipt["fileSaved"], false);
            assert_eq!(receipt["saveFileRequested"], false);
            assert_eq!(receipt["pngSource"], "memory");
            assert!(!receipt.contains_key("path"));
            assert!(output.staged_path().is_none());
            let decoded = crate::providers::vision::decode_png_bytes_with_budget(&bytes, 1024).unwrap();
            assert_eq!((decoded.width, decoded.height), (1, 2));
            assert_eq!(decoded.rgba, vec![4, 5, 6, 255, 10, 11, 12, 255]);
        }

        #[test]
        fn memory_png_enforces_encoded_budget_at_exact_boundary() {
            let mut encoded = Vec::new();
            let expected_digest = write_rgba_png_to_writer(&mut encoded, 2, 2, &[255; 16]).unwrap();
            let output = memory_output(encoded.len(), None, &|| Some(true));
            assert_eq!(output.write(2, 2, &[255; 16]).unwrap(), expected_digest);
            let (result, bytes) = take_output_bytes(Ok(output.metadata(JsonObject::new()).unwrap()), &output);
            assert!(result.is_ok());
            assert_eq!(bytes.unwrap(), encoded);

            let output = memory_output(encoded.len() - 1, None, &|| Some(true));
            let error = output.write(2, 2, &[255; 16]).unwrap_err();
            assert_eq!(error.code, "budget_exceeded");
            assert_eq!(error.payload["degradedReason"], "inline_png_budget_exceeded");
            assert_eq!(error.payload["captureStage"], "output_encode");
            let (result, bytes) = take_output_bytes(Err(error), &output);
            assert!(result.is_err());
            assert!(bytes.is_none());
            assert!(output.staged_path().is_none());
        }

        #[test]
        fn bounded_png_buffer_rejects_overflow_before_storing_bytes() {
            let mut buffer = BoundedPngBuffer { bytes: Vec::new(), limit: 4, exceeded: false };
            buffer.write_all(&[1, 2]).unwrap();
            buffer.write_all(&[3, 4]).unwrap();
            assert!(!buffer.exceeded);
            assert!(buffer.write_all(&[5]).is_err());
            assert!(buffer.exceeded);
            assert_eq!(buffer.bytes, vec![1, 2, 3, 4]);
        }

        #[test]
        fn memory_png_discards_output_after_final_identity_or_state_refusal() {
            use std::cell::Cell;

            for (final_identity, minimized) in [(Some(false), Some(false)), (None, Some(false)), (Some(true), None)] {
                let matched = Cell::new(Some(true));
                let matches = || matched.get();
                let output = memory_output(1024, None, &matches);
                let digest = output.write(2, 2, &[255; 16]).unwrap();
                let mut receipt = output.metadata(JsonObject::new()).unwrap();
                receipt.insert("pngSha256".into(), json!(digest));
                matched.set(final_identity);
                let (result, state) = check_file_sample(Ok(receipt), minimized, &output);
                assert_eq!(state, None);
                let (result, bytes) = take_output_bytes(result, &output);
                let error = result.unwrap_err();
                assert_eq!(error.payload["visualTargetIdentityPhase"], "after_capture");
                assert_eq!(error.payload["captureOutputDelivered"], false);
                assert_eq!(error.payload["fileSaved"], false);
                assert_eq!(error.payload["pngSource"], "memory");
                assert!(!error.payload.contains_key("pngSha256"));
                assert!(!error.payload.contains_key("path"));
                assert!(bytes.is_none());
                assert!(output.metadata(JsonObject::new()).is_err());
                assert!(output.staged_path().is_none());
            }
        }

        #[test]
        fn memory_png_placeholder_and_encoding_failure_do_not_leave_pending_output() {
            let output = memory_output(1024, None, &|| Some(true));
            let mut progress = JsonObject::new();
            mark_capture_not_attempted(&mut progress);
            write_placeholder_png(&output, &mut progress, "minimized_no_frame").unwrap();
            record_png_output(&mut progress, 200, 100);
            assert_eq!(progress["pngPlaceholder"], true);
            assert_eq!(progress["pngDimensions"], json!({"width": 1, "height": 1}));
            let (_, bytes) = take_output_bytes(Ok(output.metadata(progress).unwrap()), &output);
            let decoded = crate::providers::vision::decode_png_bytes_with_budget(&bytes.unwrap(), 1024).unwrap();
            assert_eq!((decoded.width, decoded.height), (1, 1));
            assert_eq!(decoded.rgba, vec![0; 4]);

            output.write(2, 2, &[255; 16]).unwrap();
            assert!(output.write(2, 2, &[255; 4]).is_err());
            assert!(output.metadata(JsonObject::new()).is_err());
            assert!(output.staged_path().is_none());
        }

        // The observer runs only after real capture and its metadata have completed.
        pub(super) fn notify_capture_completed(
            window_hash: &str, result: &Result<InMemoryFrame, ProviderError>,
        ) {
            visual_wait_live_tests::notify_capture_completed(window_hash, result);
        }

        mod visual_wait_live_tests {
            use super::*;

            include!("screenshot_visual_wait_live_tests.rs");
        }

        #[test]
        fn completed_frame_metadata_separates_native_delivery_from_verification() {
            for fallback in [false, true] {
                for delivered in [false, true] {
                    let evidence = completed_frame_evidence(
                        3, 2, 24, fallback, delivered, Some(FrameByteBudget::new(32)),
                    );
                    assert_eq!(evidence["captureAttempted"], json!(true));
                    assert_eq!(evidence["captureProduced"], json!(true));
                    assert_eq!(evidence["captureFrameReadbackCompleted"], json!(true));
                    assert_eq!(evidence["captureOutputDelivered"], json!(delivered));
                    assert_eq!(evidence["printWindowFallbackAttempted"], json!(fallback));
                    assert_eq!(evidence["captureFrameDimensions"], json!({ "width": 3, "height": 2 }));
                    assert_eq!(evidence["captureFrameByteCount"], json!(24));
                    assert_eq!(evidence["captureFrameByteBudget"], json!(32));
                    for key in [
                        "verified", "visualChangeObserved", "backgroundSafe",
                        "foregroundPreserved", "cursorPreserved", "windowStateChanged",
                    ] {
                        assert!(evidence.get(key).is_none(), "{key} is not established by native frame delivery");
                    }
                }
            }
        }

        #[test]
        fn failed_capture_metadata_keeps_unknown_readback_and_original_failure() {
            for (code, input, produced, readback) in [
                ("internal_error", json!({}), serde_json::Value::Null, serde_json::Value::Null),
                ("internal_error", json!({ "printWindowFrameProduced": true }), json!(true), json!(true)),
                ("budget_exceeded", json!({ "captureProduced": false }), json!(false), json!(false)),
                ("internal_error", json!({
                    "captureProduced": true, "captureFrameReadbackCompleted": null
                }), json!(true), serde_json::Value::Null),
            ] {
                let mut error = ProviderError::new(code, "original capture failure", input.as_object().unwrap().clone());
                error.payload.extend(json!({
                    "route": "print-window", "captureStage": "original_stage",
                    "foregroundPreserved": false, "cursorPreserved": null, "backgroundSafe": false,
                    "wgcCleanup": { "apiAcknowledged": true, "resourceReleaseVerified": false },
                    "captureFrameByteBudget": 16,
                }).as_object().unwrap().clone());
                capture_failure_progress(&mut error, true, FrameByteBudget::default());
                assert_eq!(error.code, code);
                assert_eq!(error.message, "original capture failure");
                assert_eq!(error.payload["captureAttempted"], json!(true));
                assert_eq!(error.payload["captureProduced"], produced);
                assert_eq!(error.payload["captureFrameReadbackCompleted"], readback);
                assert_eq!(error.payload["captureOutputDelivered"], json!(false));
                assert_eq!(error.payload["printWindowFallbackAttempted"], json!(true));
                assert_eq!(error.payload["captureStage"], json!("original_stage"));
                assert_eq!(error.payload["captureFrameByteBudget"], json!(16));
                assert_eq!(error.payload["foregroundPreserved"], json!(false));
                assert_eq!(error.payload["cursorPreserved"], serde_json::Value::Null);
                assert_eq!(error.payload["backgroundSafe"], json!(false));
                assert_eq!(error.payload["wgcCleanup"]["resourceReleaseVerified"], json!(false));
            }
        }

        #[test]
        fn capture_preflight_visibility_loss_retains_wake_without_attempting_pixels() {
            assert!(require_visible_window(true).is_ok());
            let options = CaptureOptions {
                minimized_strategy: MinimizedStrategy::BackgroundWake, capture_cursor: false,
            };
            let observation = SessionObservation {
                foreground_preserved: Some(true), cursor_preserved: Some(false),
            };
            let file = finish_file_capture(
                Err(require_visible_window(false).unwrap_err()), options, Some(true), None,
                observation, Some(controlled_applied_wake()),
            ).unwrap_err();
            let memory = finish_memory_capture(
                Err(require_visible_window(false).unwrap_err()), options, Some(true), None,
                observation, Some(controlled_applied_wake()),
            ).unwrap_err();
            for error in [file, memory] {
                let payload = error.payload;
                assert_eq!(payload["degradedReason"], json!("window_not_visible"));
                assert_eq!(payload["captureRoute"], json!("none"));
                assert_eq!(payload["minimizedWakeApplied"], json!(true));
                assert_eq!(payload["windowStateChanged"], json!(null));
                assert_eq!(payload["foregroundPreserved"], json!(true));
                for key in ["captureAttempted", "captureReliable", "captureProduced", "cursorPreserved",
                    "backgroundSafe", "observationCompleted", "printWindowFallbackAttempted"] {
                    assert_eq!(payload[key], json!(false), "{key}");
                }
            }
        }

        #[test]
        fn normalize_capture_bounds_handles_negative_multimonitor_and_empty_rects() {
            let neg = normalize_capture_bounds(-1920, -200, -640, 880);
            assert_eq!(neg.left, -1920);
            assert_eq!(neg.top, -200);
            assert_eq!(neg.width, 1280);
            assert_eq!(neg.height, 1080);
            assert!(neg.negative_origin);
            assert!(!neg.empty);

            let empty = normalize_capture_bounds(100, 100, 100, 50);
            assert!(empty.empty);
            assert_eq!(empty.width, 0);
            assert_eq!(empty.height, 0);
        }

        #[test]
        fn bgra_to_rgba_swaps_red_and_blue_channels() {
            let bgra = [10u8, 20, 30, 0, 1, 2, 3, 4];
            let rgba = bgra_to_rgba(&bgra, 2);
            assert_eq!(rgba, vec![30, 20, 10, 255, 3, 2, 1, 255]);
        }

        #[test]
        fn synthetic_fallback_frames_keep_route_and_reject_black_visual_input() {
            let budget = FrameByteBudget::default();
            let output = PrintFixturePng::new(format!(
                "wcm-fallback-{}.png", crate::result::trace_id(),
            ));
            for (size, red, wgc_black) in [(1, 0, false), (2, 0, true), (2, 1, false), (2, 255, true)] {
                let bounds = normalize_capture_bounds(0, 0, size, size);
                let pixels = [red, 0, 0, 255].repeat((size * size) as usize);
                let frame = || PrintWindowFrame {
                    bounds, source_dimensions: (bounds.width, bounds.height), rgba: pixels.clone(),
                    all_black: is_black_frame(&pixels, bounds.width, bounds.height), worker: None,
                };
                let wgc_error = Some("controlled WGC fallback".to_string());
                let cleanup = controlled_wgc_cleanup(false).payload();
                let mut outcome = write_print_window_frame(
                    &stable_output(&output.0), frame(), wgc_black, wgc_error.clone(), cleanup.clone(), budget,
                ).unwrap();
                record_png_output(&mut outcome.capture_progress, outcome.width, outcome.height);
                let image = crate::providers::vision::decode_png_bytes(&fs::read(&output.0).unwrap()).unwrap();
                assert_eq!(image.rgba, pixels);
                assert_eq!(outcome.route, "print-window");
                assert_eq!(outcome.reliable, red != 0);
                assert_eq!(outcome.capture_progress["pngPlaceholder"], json!(false));
                assert_eq!(outcome.capture_progress["allBlackFrame"], json!(red == 0));
                let memory = finish_print_window_memory(Ok(frame()), wgc_black, wgc_error, cleanup, budget);
                if red == 0 {
                    let mut error = memory.unwrap_err();
                    attach_memory_capture_failure(&mut error, Some(false), Some(false),
                        SessionObservation::default(), CaptureOptions::default(), None);
                    assert_eq!(error.payload["captureRoute"], json!("print-window"));
                    assert_eq!(error.payload["degradedReason"], json!("background_capture_unavailable_or_black"));
                    assert_eq!(error.payload["allBlackFrame"], json!(true));
                    assert_eq!(error.payload["captureProduced"], json!(true));
                    assert_eq!(error.payload["captureOutputDelivered"], json!(false));
                    assert_eq!(error.payload["captureReliable"], json!(false));
                    assert_eq!(error.payload["observationStatus"], json!("unavailable"));
                } else {
                    let memory = memory.unwrap();
                    assert_eq!(memory.rgba, pixels);
                    assert_eq!(memory.degraded_reason, outcome.degraded_reason);
                    assert_eq!(memory.route, outcome.route);
                }
            }
        }

        #[test]
        fn synthetic_black_wgc_pixel_reports_degradation_without_fallback() {
            let output = PrintFixturePng::new(format!(
                "wcm-black-wgc-{}.png", crate::result::trace_id(),
            ));
            let frame = wgc::CapturedFrame {
                width: 1, height: 1, rgba: vec![0, 0, 0, 255], ..controlled_wgc_frame()
            };
            let outcome = capture_window_background_from_wgc_result(
                synthetic_target(), normalize_capture_bounds(0, 0, 1, 1), &stable_output(&output.0), Ok(frame),
                controlled_wgc_cleanup(false), FrameByteBudget::default(),
            ).unwrap();
            assert_eq!(outcome.route, "wgc-d3d11");
            assert!(!outcome.reliable);
            assert_eq!(outcome.degraded_reason, Some("wgc_black_frame"));
            assert_eq!(outcome.capture_progress["allBlackFrame"], json!(true));
            assert_eq!(outcome.capture_progress["printWindowFallbackAttempted"], json!(false));
        }

        #[test]
        fn placeholder_png_preserves_missing_frame_reason_on_write_failure() {
            let output = PrintFixturePng::new(format!(
                "wcm-placeholder-{}.png", crate::result::trace_id(),
            ));
            let mut progress = JsonObject::new();
            mark_capture_not_attempted(&mut progress);
            write_placeholder_png(&stable_output(&output.0), &mut progress, "minimized_no_frame").unwrap();
            assert_eq!(progress.get("allBlackFrame"), Some(&serde_json::Value::Null));
            let image = crate::providers::vision::decode_png_bytes(&fs::read(&output.0).unwrap()).unwrap();
            assert_eq!((image.width, image.height), (1, 1));
            assert_eq!(image.rgba, [0; 4]);

            let blocked = output.0.join("shot.png");
            for reason in ["minimized_no_frame", "empty_window_bounds"] {
                let error = write_placeholder_png(&stable_output(&blocked), &mut progress, reason).unwrap_err();
                assert_eq!(error.payload.get("allBlackFrame"), Some(&serde_json::Value::Null));
                assert_eq!(error.payload["captureStage"], json!("output_write"));
                assert_eq!(error.payload["degradedReason"], json!("capture_output_write_failed"));
                assert_eq!(error.payload["pngPlaceholderReason"], json!(reason));
                assert_eq!(error.payload["captureAttempted"], json!(false));
                assert_eq!(error.payload["captureProduced"], json!(false));
                assert_eq!(error.payload["captureOutputCompleted"], json!(false));
                assert!(!error.payload.contains_key("pngPlaceholder"));
                assert!(!error.payload.contains_key("pngDimensions"));
            }
        }

        #[test]
        fn png_output_separates_placeholder_geometry_from_real_frames() {
            let mut progress = JsonObject::new();
            mark_capture_not_attempted(&mut progress);
            for (width, height) in [(1920, 1080), (0, 0)] {
                record_png_output(&mut progress, width, height);
                assert_eq!(progress["pngPlaceholder"], json!(true));
                assert_eq!(progress["pngDimensions"], json!({"width":1,"height":1}));
                assert_eq!(progress["captureProduced"], json!(false));
                assert!(!progress.contains_key("captureFrameDimensions"));
            }
            for (width, height) in [(1, 1), (720, 480)] {
                let mut progress = completed_frame_evidence(
                    width, height, (width * height * 4) as usize, true, true, None,
                );
                record_png_output(&mut progress, width, height);
                assert_eq!(progress["pngPlaceholder"], json!(false));
                assert_eq!(progress["pngDimensions"], progress["captureFrameDimensions"]);
            }
        }

        #[test]
        fn ocr_region_compacts_only_selected_rows_and_rejects_unusable_crops() {
            let region = CaptureRegion { left: 1, top: 1, width: 2, height: 2 };
            let pixels = || (0..9u8).flat_map(|n| [n, 0, 0, 255]).collect::<Vec<_>>();
            let mut rgba = pixels();
            region.crop_for_recognition(3, 3, &mut rgba).unwrap();
            assert_eq!(rgba, [4,0,0,255, 5,0,0,255, 7,0,0,255, 8,0,0,255]);
            for left in [2, u32::MAX] {
                let mut rgba = pixels();
                let outside = CaptureRegion { left, ..region };
                let err = outside.crop_for_recognition(3, 3, &mut rgba).unwrap_err();
                assert_eq!(err.code, "validation_failed");
                assert_eq!(err.payload["inputPath"], "$.query.region");
                assert_eq!(rgba, pixels());
            }
            let mut dark = vec![0; 36];
            dark[0] = 255; // Light outside the requested area cannot make it usable.
            let err = region.crop_for_recognition(3, 3, &mut dark).unwrap_err();
            assert_eq!(err.code, "provider_unavailable");
            assert_eq!(err.payload["degradedReason"], "recognition_region_black");
        }

        #[test]
        fn black_frame_detection_keeps_sparse_content_between_sample_positions() {
            let mut rgba = [0, 0, 0, 255].repeat(256 * 128);
            assert!(is_black_frame(&rgba, 256, 128));
            for channel in 0..3 {
                let index = rgba.len() - 4 + channel;
                rgba[index] = 1;
                assert!(!is_black_frame(&rgba, 256, 128));
                rgba[index] = 0;
            }
        }

        #[test]
        fn black_frame_detection_respects_frame_bounds_and_rejects_short_buffers() {
            let rgba = [0, 0, 0, 255, 200, 150, 100, 255];
            assert!(is_black_frame(&rgba, 1, 1));
            assert!(!is_black_frame(&rgba, 2, 1));
            assert!(is_black_frame(&rgba[..7], 2, 1));
            assert!(is_black_frame(&rgba, 0, 1));
            assert!(is_black_frame(&rgba, u32::MAX, u32::MAX));
        }

        #[test]
        fn write_rgba_png_writes_valid_png_file() {
            let tmp = PrintFixturePng::new(format!(
                "wcm-shot-unit-{}.png",
                std::process::id()
            ));
            let rgba = [255u8, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255];
            let digest = write_rgba_png(&tmp.0, 2, 2, &rgba).unwrap();
            let bytes = fs::read(&tmp.0).unwrap();
            assert_eq!(digest, format!("{:x}", Sha256::digest(&bytes)));
            assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
            assert!(bytes.len() > 24);
        }

        #[test]
        fn file_capture_minimized_state_takes_precedence_over_visibility_style() {
            assert_eq!(file_window_state(true, true), "minimized");
            assert_eq!(file_window_state(true, false), "minimized");
            assert_eq!(file_window_state(false, true), "visible");
            assert_eq!(file_window_state(false, false), "hidden");
        }

        #[test]
        fn screenshot_capture_returns_target_not_found_for_unknown_hash() {
            let file = deferred_output_fixture("wcm-shot-missing");
            fs::write(&file.0, b"original").unwrap();
            let err = screenshot_capture("nonexistent-window-hash", &file.0).unwrap_err();
            assert_eq!(err.code, "target_not_found");
            assert!(!err.payload.contains_key("windowState"));
            for key in [
                "dispatched", "verified", "observationCompleted", "captureAttempted", "captureProduced",
                "captureFrameReadbackCompleted", "captureOutputDelivered", "printWindowFallbackAttempted",
            ] {
                assert_eq!(err.payload.get(key), Some(&json!(false)), "{key}");
            }
            for key in ["visualTargetIdentityPhase", "visualTargetIdentityMatched", "captureError", "captureDegradedReason"] {
                assert!(!err.payload.contains_key(key), "{key}");
            }
            assert_eq!(err.payload.get("visualChangeObserved"), Some(&serde_json::Value::Null));
            assert_eq!(err.payload["observationStatus"], json!("unavailable"));
            assert_eq!(err.payload.get("captureReliable"), Some(&json!(false)));
            let observed_preserved = err.payload.get("foregroundPreserved") == Some(&json!(true))
                && err.payload.get("cursorPreserved") == Some(&json!(true));
            assert_eq!(err.payload.get("backgroundSafe"), Some(&json!(observed_preserved)));
            assert_eq!(err.payload.get("route"), Some(&json!("none")));
            assert_eq!(err.payload.get("windowMinimizedBefore"), Some(&serde_json::Value::Null));
            assert_eq!(err.payload.get("windowMinimizedAfter"), Some(&serde_json::Value::Null));
            assert_eq!(err.payload.get("windowStateChanged"), Some(&serde_json::Value::Null));
            assert_eq!(err.payload.get("wokeFromMinimized"), Some(&json!(false)));
            assert_eq!(err.payload.get("minimizedWakeApplied"), Some(&json!(false)));
            assert_eq!(
                err.payload.get("degradedReason"),
                Some(&json!("target_not_found"))
            );
            assert_eq!(err.payload.get("fallbackRequired"), Some(&json!(true)));
            assert_eq!(fs::read(&file.0).unwrap(), b"original");
        }

        fn applied_file_wake() -> BackgroundWakeOutcome {
            BackgroundWakeOutcome {
                identity_phase: crate::providers::window::WakeIdentityPhase::Readback, identity_matched: Some(true),
                was_minimized: true,
                still_minimized: false,
                foreground_preserved: Some(true),
                cursor_preserved: Some(true),
                applied: true,
                z_order_lowered: true,
                z_order_at_bottom: Some(true),
                z_order_above_shell: None, settled_z_order: (None, None),
                error: None,
            }
        }

        #[test]
        fn wake_identity_loss_blocks_file_and_memory_capture() {
            let options = CaptureOptions {
                minimized_strategy: MinimizedStrategy::BackgroundWake, capture_cursor: false,
            };
            let observation = SessionObservation { foreground_preserved: Some(true), cursor_preserved: Some(true) };
            for matched in [None, Some(false)] {
                let wake = BackgroundWakeOutcome {
                    identity_phase: crate::providers::window::WakeIdentityPhase::AfterSettle,
                    identity_matched: matched, ..applied_file_wake()
                };
                let error = || require_safe_wake(&wake).unwrap_err();
                let file = finish_file_capture(Err(error()), options, Some(true), Some(false),
                    observation, Some(wake.clone())).unwrap_err();
                let memory = finish_memory_capture(Err(error()), options, Some(true), Some(false),
                    observation, Some(wake)).unwrap_err();
                for err in [file, memory] {
                    let mut receipt = JsonObject::new();
                    super::super::copy_capture_evidence(&err.payload, &mut receipt);
                    assert_eq!(receipt["wakeTargetIdentityMatched"], json!(matched));
                    assert_eq!(receipt["wakeTargetIdentityPhase"], "after_settle");
                    assert_eq!(receipt.get("wakeSettledMinimized"), Some(&serde_json::Value::Null));
                    assert_eq!(receipt["minimizedWakeApplied"], true);
                    assert_eq!(receipt["windowMinimizedAfter"], serde_json::Value::Null);
                    assert_eq!(receipt["windowStateChanged"], serde_json::Value::Null);
                    for key in ["captureAttempted", "captureProduced", "captureReliable", "backgroundSafe"] {
                        assert_eq!(err.payload[key], false, "{key}");
                    }
                }
            }
        }

        #[test]
        fn file_capture_reports_final_samples_separately_from_applied_wake() {
            for (after, expected_change) in [
                (Some(false), json!(true)),
                (Some(true), json!(false)),
                (None, serde_json::Value::Null),
            ] {
                for failed in [false, true] {
                    let payload = json!({
                        "route":"print-window",
                        "captureReliable":!failed,
                        "backgroundSafe":true,
                        "windowStateChanged":true,
                        "wgcError":"Controlled WGC failure",
                        "degradedReason":"wgc_unavailable_used_print_window",
                    }).as_object().cloned().unwrap();
                    let original = if failed {
                        Err(ProviderError::new(
                            "provider_unavailable", "Controlled late PNG failure.", payload,
                        ))
                    } else {
                        Ok(payload)
                    };
                    let result = finish_file_capture(
                        original,
                        CaptureOptions {
                            minimized_strategy: MinimizedStrategy::BackgroundWake,
                            ..Default::default()
                        },
                        Some(true),
                        after,
                        SessionObservation {
                            foreground_preserved: Some(true),
                            cursor_preserved: Some(true),
                        },
                        Some(applied_file_wake()),
                    );
                    let payload = match &result {
                        Ok(payload) => payload,
                        Err(error) => {
                            assert_eq!(error.code, "provider_unavailable");
                            assert_eq!(error.message, "Controlled late PNG failure.");
                            &error.payload
                        }
                    };
                    assert_eq!(result.is_err(), failed);
                    assert_eq!(payload["route"], json!("print-window"));
                    assert_eq!(payload["captureRoute"], json!("print-window"));
                    assert_eq!(payload["dispatched"], json!(false));
                    assert_eq!(payload["verified"], json!(false));
                    assert_eq!(payload["visualChangeObserved"], json!(null));
                    assert_eq!(payload["captureReliable"], json!(!failed));
                    assert_eq!(payload["wgcError"], json!("Controlled WGC failure"));
                    assert_eq!(payload["minimizedStrategy"], json!("background_wake"));
                    assert_eq!(payload["minimizedWakeApplied"], json!(true));
                    assert_eq!(payload["wokeFromMinimized"], json!(true));
                    assert_eq!(payload["windowMinimizedBefore"], json!(true));
                    assert_eq!(payload["windowMinimizedAfter"], json!(after));
                    assert_eq!(payload["windowStateChanged"], expected_change);
                    assert_eq!(payload["wakeZOrderAtBottom"], json!(true));
                    assert_eq!(payload["wakeZOrderAboveShell"], serde_json::Value::Null);
                    assert_eq!(payload["wakeZOrderBoundary"], json!("absolute_bottom"));
                    assert_eq!(payload["foregroundPreserved"], json!(true));
                    assert_eq!(payload["cursorPreserved"], json!(true));
                }
            }
        }

        #[test]
        fn file_capture_keeps_missing_samples_unknown_and_native_unsafe_state() {
            let mut wake = applied_file_wake();
            wake.foreground_preserved = None;
            wake.error = Some("Controlled missing foreground sample.".to_string());
            for (provider_safe, outcome) in [
                (false, None),
                (true, Some(wake)),
            ] {
                let captured = finish_file_capture(
                    Ok(json!({"route":"wgc-d3d11","backgroundSafe":provider_safe})
                        .as_object().cloned().unwrap()),
                    CaptureOptions {
                        minimized_strategy: MinimizedStrategy::BackgroundWake,
                        ..Default::default()
                    },
                    None,
                    Some(false),
                    SessionObservation {
                        foreground_preserved: Some(true),
                        cursor_preserved: Some(true),
                    },
                    outcome,
                ).unwrap();
                assert_eq!(captured["windowMinimizedBefore"], serde_json::Value::Null);
                assert_eq!(captured["windowMinimizedAfter"], json!(false));
                assert_eq!(captured["windowStateChanged"], serde_json::Value::Null);
                assert_eq!(captured["backgroundSafe"], json!(false));
                assert_eq!(captured["foregroundPreserved"], json!(true));
                assert_eq!(captured["cursorPreserved"], json!(true));
                if provider_safe {
                    assert_eq!(captured["minimizedWakeApplied"], json!(true));
                    assert_eq!(captured["wakeForegroundPreserved"], serde_json::Value::Null);
                    assert_eq!(
                        captured["wakeError"],
                        json!("Controlled missing foreground sample."),
                    );
                }
            }
        }
    }
}

#[cfg(windows)]
pub use imp::{
    InMemoryFrame, capture_window_rgba, capture_window_rgba_with_options,
    screenshot_capture, screenshot_capture_with_options,
};

#[cfg(windows)]
pub(crate) use imp::{VisualCapture, VisualWait, capture_bound_frame, capture_checked_frame, capture_interaction_frame, fallback_identity_error, worker_identity_error};
#[cfg(windows)]
pub(crate) use imp::{attach_print_window_source_dimensions, screenshot_capture_in_memory_with_region, screenshot_capture_with_region, serve_print_window_worker};

#[cfg(not(windows))]
pub(crate) fn screenshot_capture_in_memory_with_region(
    _window_handle_hash: &str, _options: CaptureOptions, _region: Option<CaptureRegion>,
) -> Result<(crate::types::JsonObject, Vec<u8>), crate::providers::ProviderError> {
    let mut error = crate::providers::ProviderError::unavailable(
        "Win32 screenshot provider is only available on Windows.",
    );
    error.payload.insert("fileSaved".into(), serde_json::json!(false));
    error.payload.insert("saveFileRequested".into(), serde_json::json!(false));
    error.payload.insert("pngSource".into(), serde_json::json!("memory"));
    Err(error)
}

#[cfg(not(windows))]
pub(crate) fn screenshot_capture_with_region(
    window_handle_hash: &str, output_path: &std::path::Path, options: CaptureOptions,
    _region: Option<CaptureRegion>,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    screenshot_capture_with_options(window_handle_hash, output_path, options)
}

#[cfg(not(windows))]
pub fn screenshot_capture(
    _window_handle_hash: &str,
    _output_path: &std::path::Path,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "Win32 screenshot provider is only available on Windows.",
    ))
}

#[cfg(not(windows))]
pub fn screenshot_capture_with_options(
    _window_handle_hash: &str,
    _output_path: &std::path::Path,
    _options: CaptureOptions,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "Win32 screenshot provider is only available on Windows.",
    ))
}

#[cfg(test)]
mod evidence_tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn native_capture_copy_preserves_unknowns_without_overwriting_session_samples() {
        let source = json!({
            "captureRoute": "wgc", "captureReliable": false,
            "captureAttempted": true, "captureProduced": false,
            "captureFrameReadbackCompleted": true, "captureOutputDelivered": false,
            "printWindowFallbackAttempted": false,
            "captureFrameDimensions": { "width": 3, "height": 2 },
            "captureFrameByteCount": 24, "captureFrameByteBudget": 16,
            "overBudgetFrameAllocationAttempted": false,
            "captureStage": "frame_budget", "wgcRuntimeLifetime": null,
            "wgcCleanup": { "apiAcknowledged": false, "resourceReleaseVerified": false },
            "printWindowWorker": {
                "workerRequestSubmitted": true, "frameProduced": null,
                "workerIpcEofObserved": true, "workerReplyCompleted": false,
                "workerProgressScope": "worker_reported_program_boundary",
                "workerProgressLimit": 8, "workerProgressCount": 1,
                "workerLastStage": "native_geometry_query",
                "workerLastStageSequence": 1, "workerLastStageElapsedMs": 0,
                "workerProgressWriteFailure": {
                    "stage": "frame_allocation", "sequence": 2,
                    "code": "provider_unavailable", "message": "original progress write failure",
                },
                "resourceReleaseVerified": false, "desktop": { "bindingVerified": false },
            },
            "wgcCleanupFailed": true, "dpiContextRestored": null,
            "backgroundSafe": false, "foregroundPreserved": null, "cursorPreserved": false,
            "sessionObservationReason": "worker_sample",
            "windowStateChanged": true, "pngBase64": "not-evidence",
        }).as_object().unwrap().clone();
        let mut destination = json!({
            "backgroundSafe": true, "foregroundPreserved": true, "cursorPreserved": true,
            "sessionObservationReason": "parent_sample",
        }).as_object().unwrap().clone();
        copy_native_capture_evidence(&source, &mut destination);
        for key in [
            "captureRoute", "captureReliable", "captureAttempted", "captureProduced",
            "captureFrameReadbackCompleted", "captureOutputDelivered", "printWindowFallbackAttempted",
            "captureFrameDimensions", "captureFrameByteCount", "captureFrameByteBudget",
            "overBudgetFrameAllocationAttempted", "captureStage", "wgcRuntimeLifetime",
            "wgcCleanup", "wgcCleanupFailed", "dpiContextRestored",
            "printWindowWorker",
        ] {
            assert_eq!(destination.get(key), source.get(key), "{key}");
        }
        assert_eq!(destination["backgroundSafe"], json!(true));
        assert_eq!(destination["foregroundPreserved"], json!(true));
        assert_eq!(destination["cursorPreserved"], json!(true));
        assert_eq!(destination["sessionObservationReason"], json!("parent_sample"));
        assert!(!destination.contains_key("windowStateChanged"));
        assert!(!destination.contains_key("pngBase64"));
    }

    #[test]
    fn visual_consumers_retain_fallback_failure_and_unknown_session_evidence() {
        let mut source = json!({
            "captureRoute": "print-window",
            "captureReliable": true,
            "backgroundSafe": false,
            "foregroundPreserved": null,
            "cursorPreserved": null,
            "sessionObservationReason": "user_session_observation_unavailable",
            "degradedReason": "wgc_unavailable_used_print_window",
            "wgcError": "WGC unavailable",
            "wgcRuntimeLifetime": null,
            "intrusiveFallbackRequired": false,
            "windowMinimizedBefore": false,
            "windowMinimizedAfter": true,
            "windowStateChanged": true,
            "minimizedStrategy": "report_only",
            "observationCompleted": false,
            "observationStatus": "unavailable",
            "captureStage": "dpi_scope_restore",
            "captureBounds": { "left": 20, "top": 30, "width": 2, "height": 2 },
            "captureDimensionLimit": 16384,
            "dpiContextRestored": false,
            "dpiContextError": { "code": "print_window_dpi_context_restore_failed" },
            "printWindowFrameProduced": true,
            "printWindowSourceDimensions": { "width": 2, "height": 2 },
            "printWindowResampled": false,
            "printWindowNativeBounds": { "left": 20, "top": 30, "width": 2, "height": 2 },
            "captureAttempted": true,
            "captureProduced": false,
            "captureFrameDimensions": { "width": 3, "height": 2 },
            "captureFrameByteCount": 24,
            "captureFrameByteBudget": 16,
            "overBudgetFrameAllocationAttempted": false,
            "printWindowFallbackAttempted": false,
            "captureFrameReadbackCompleted": true,
            "captureOutputDelivered": false,
            "wgcCleanup": { "apiAcknowledged": false, "resourceReleaseVerified": false },
            "wgcCleanupFailed": true,
            "ocrCleanup": { "apiAcknowledged": true, "resourceReleaseVerified": false },
            "ocrRecognitionCompleted": true,
            "ocrResultDelivered": false,
        });
        source.as_object_mut().unwrap().extend(json!({
            "minimizedWakeAttempted": true,
            "minimizedWakeApplied": true,
            "wokeFromMinimized": true,
            "zOrderLowered": true,
            "wakeZOrderAtBottom": null,
            "wakeZOrderAboveShell": false,
            "wakeZOrderBoundary": "unconfirmed",
            "wakeZOrderObservationScope": "native_sample",
            "wakeForegroundPreserved": null,
            "wakeError": "controlled wake readback failure",
        }).as_object().unwrap().clone());
        let mut destination = crate::types::JsonObject::new();
        copy_capture_evidence(source.as_object().unwrap(), &mut destination);
        assert_eq!(json!(destination), source);
    }

    #[cfg(windows)]
    #[test]
    fn memory_frame_evidence_does_not_claim_unknown_session_or_black_frame_reliability() {
        let frame = InMemoryFrame {
            route: "test-frame", degraded_reason: None, wgc_error: None,
            wgc_runtime_lifetime: None,
            wgc_cleanup: None,
            width: 1, height: 1, left: 0, top: 0, rgba: vec![0; 4], all_black: true,
            session_observation: crate::providers::window::SessionObservation::default(),
            window_minimized_before: None, window_minimized_after: None,
            minimized_strategy: MinimizedStrategy::ReportOnly, window_wake: None,
            print_window_source_dimensions: None,
            print_window_worker: None,
            frame_byte_budget: None,
            capture_cursor: false, wgc_observation: Default::default(),
        };
        let evidence = frame.capture_evidence();
        assert_eq!(evidence["captureReliable"], json!(false));
        assert_eq!(evidence["captureAttempted"], json!(true));
        assert_eq!(evidence["captureProduced"], json!(true));
        assert_eq!(evidence["captureFrameReadbackCompleted"], json!(true));
        assert_eq!(evidence["captureOutputDelivered"], json!(true));
        assert_eq!(evidence["captureFrameDimensions"], json!({ "width": 1, "height": 1 }));
        assert_eq!(evidence["captureFrameByteCount"], json!(4));
        assert_eq!(evidence["captureFrameByteBudget"], serde_json::Value::Null);
        assert_eq!(evidence["backgroundSafe"], json!(false));
        assert_eq!(evidence["foregroundPreserved"], serde_json::Value::Null);
        assert_eq!(evidence["windowStateChanged"], serde_json::Value::Null);
        assert_eq!(evidence["minimizedStrategy"], json!("report_only"));
    }

    #[cfg(windows)]
    #[test]
    fn visual_query_capture_options_require_an_explicit_valid_wake_strategy() {
        let defaults = CaptureOptions::for_visual_query(&crate::types::JsonObject::new()).unwrap();
        assert_eq!(defaults.minimized_strategy, MinimizedStrategy::ReportOnly);
        assert!(!defaults.capture_cursor);
        for (value, expected) in [
            ("report_only", MinimizedStrategy::ReportOnly),
            ("background_wake", MinimizedStrategy::BackgroundWake),
        ] {
            let query = json!({"minimizedStrategy":value}).as_object().unwrap().clone();
            assert_eq!(CaptureOptions::for_visual_query(&query).unwrap().minimized_strategy, expected);
        }
        for value in [json!(null), json!(true), json!("restore"), json!("")] {
            let query = json!({"minimizedStrategy":value}).as_object().unwrap().clone();
            let error = CaptureOptions::for_visual_query(&query).unwrap_err();
            assert_eq!(error.code, "validation_failed");
            assert_eq!(error.payload["captureAttempted"], json!(false));
            assert_eq!(error.payload["captureProduced"], json!(false));
            assert_eq!(error.payload["captureFrameReadbackCompleted"], json!(false));
            assert_eq!(error.payload["captureOutputDelivered"], json!(false));
            assert_eq!(error.payload["printWindowFallbackAttempted"], json!(false));
            assert_eq!(error.payload["observationCompleted"], json!(false));
        }
    }
}
