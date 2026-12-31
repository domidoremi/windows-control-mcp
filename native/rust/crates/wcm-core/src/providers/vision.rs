//! Background-safe visual template matching and frame-difference engine over
//! in-memory RGBA frames captured via WGC + D3D11 or `PrintWindow(PW_RENDERFULLCONTENT)`.

use std::fs::File;
use std::io::{Cursor, Read};
use std::path::Path;
use std::time::Instant;

use base64::Engine as _;
use serde_json::{Value, json};

#[cfg(windows)]
use crate::providers::screenshot::{CaptureOptions, VisualCapture};
use crate::providers::screenshot::mark_capture_not_attempted;
#[cfg(windows)]
use crate::providers::window::SessionObservation;
use crate::providers::{ProviderError, bounds_object};
use crate::result::trace_id;
use crate::types::JsonObject;

const MAX_TEMPLATE_FILE_BYTES: u64 = 16 * 1024 * 1024;
pub(crate) const MAX_PNG_DECODED_PLANE_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_TEMPLATE_SAMPLE_COMPARISONS: u64 = 50_000_000;
pub(crate) const IMAGE_TEMPLATE_FIT_NEXT_ACTION: &str =
    "Check the window size and query.region. Expand the search area or use a smaller template; no comparison was possible, so image absence is unconfirmed.";
pub(crate) const IMAGE_MATCH_BUDGET_NEXT_ACTION: &str =
    "Narrow query.region, use a more distinctive template or raise minScore where suitable; the incomplete search does not establish image absence.";
pub(crate) const IMAGE_MINIMIZED_NO_FRAME_NEXT_ACTION: &str =
    "Keep report_only to preserve the minimized state, or explicitly set query.minimizedStrategy=background_wake to attempt non-activating restoration. Restoration changes window state and does not guarantee a fresh frame. Lowering minScore cannot supply a missing frame; use a compatible semantic API or a separately authorized isolated session if capture remains unavailable.";

/// Decoded RGBA8 image buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedRgba {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Template match bounding box in local frame pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TemplateMatch {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub score: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemplateSearchPhase {
    NotStarted,
    Direct,
    Coarse,
    Refinement,
    Exact,
}

impl TemplateSearchPhase {
    fn as_str(self) -> &'static str {
        match self {
            Self::NotStarted => "not_started",
            Self::Direct => "direct",
            Self::Coarse => "coarse",
            Self::Refinement => "refinement",
            Self::Exact => "exact",
        }
    }
}

/// Completed search, including an exact perfect-match early completion.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TemplateSearchResult {
    pub matched: Option<TemplateMatch>,
    pub sample_comparisons: u64,
    pub sample_comparison_budget: u64,
    pub phase: TemplateSearchPhase,
}

impl TemplateSearchResult {
    fn evidence(self) -> Value {
        template_search_evidence(
            self.sample_comparisons, self.sample_comparison_budget, self.phase,
            self.matched.map(|matched| matched.score), true,
        )
    }
}

/// Incomplete search. A partial exact candidate does not establish the global maximum.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TemplateSearchBudgetExceeded {
    pub sample_comparisons: u64,
    pub sample_comparison_budget: u64,
    pub phase: TemplateSearchPhase,
    pub best_candidate_score: Option<f64>,
}

impl TemplateSearchBudgetExceeded {
    pub(crate) fn into_provider_error(self, mut payload: JsonObject) -> ProviderError {
        if let Some(reason) = payload.remove("degradedReason") {
            payload.insert("captureDegradedReason".to_string(), reason);
        }
        let message = "Image matching exhausted its sample-comparison budget before completing the search.";
        payload.extend(json!({
            "ok": false,
            "code": "budget_exceeded",
            "message": message,
            "route": "image-template",
            "degradedReason": "image_match_budget_exceeded",
            "observationCompleted": false,
            "observationStatus": "incomplete",
            "verified": false,
            "dispatched": false,
            "visualChangeObserved": null,
            "intrusiveFallbackRequired": false,
            "imageMatch": template_search_evidence(
                self.sample_comparisons, self.sample_comparison_budget, self.phase,
                self.best_candidate_score, false,
            ),
        }).as_object().cloned().unwrap_or_default());
        ProviderError::new("budget_exceeded", message, payload)
    }
}

fn template_search_evidence(
    comparisons: u64, budget: u64, phase: TemplateSearchPhase,
    best_candidate_score: Option<f64>, completed: bool,
) -> Value {
    json!({
        "attempted": phase != TemplateSearchPhase::NotStarted,
        "completed": completed,
        "sampleComparisons": comparisons,
        "sampleComparisonBudget": budget,
        "budgetExceeded": !completed && phase != TemplateSearchPhase::NotStarted,
        "phase": phase.as_str(),
        "bestCandidateScore": best_candidate_score,
        "budgetScope": "alpha_gte_128_pixel_rgb_comparisons_only",
    })
}

struct TemplateSearchWork<'a> {
    frame_rgba: &'a [u8],
    frame_width: usize,
    comparisons: u64,
    budget: u64,
    phase: TemplateSearchPhase,
    best_candidate_score: Option<f64>,
}

impl TemplateSearchWork<'_> {
    fn evaluate(
        &mut self, ox: u32, oy: u32, samples: &[(u32, u32, u8, u8, u8)], max_allowed_err: u64,
    ) -> Result<Option<f64>, TemplateSearchBudgetExceeded> {
        let mut total_err = 0u64;
        for &(tx, ty, tr, tg, tb) in samples {
            if self.comparisons == self.budget {
                return Err(TemplateSearchBudgetExceeded {
                    sample_comparisons: self.comparisons,
                    sample_comparison_budget: self.budget,
                    phase: self.phase,
                    best_candidate_score: self.best_candidate_score,
                });
            }
            self.comparisons += 1;
            let off = ((oy + ty) as usize * self.frame_width + (ox + tx) as usize) * 4;
            let dr = (self.frame_rgba[off] as i32 - tr as i32).unsigned_abs() as u64;
            let dg = (self.frame_rgba[off + 1] as i32 - tg as i32).unsigned_abs() as u64;
            let db = (self.frame_rgba[off + 2] as i32 - tb as i32).unsigned_abs() as u64;
            total_err += dr + dg + db;
            if total_err > max_allowed_err {
                return Ok(None);
            }
        }
        let max_possible = samples.len() as u64 * 3 * 255;
        Ok(Some(1.0 - total_err as f64 / max_possible as f64))
    }

    fn finish(self, best: Option<(u32, u32, f64)>, tpl_w: u32, tpl_h: u32) -> TemplateSearchResult {
        TemplateSearchResult {
            matched: best.map(|(x, y, score)| TemplateMatch {
                left: x as i32, top: y as i32, width: tpl_w, height: tpl_h, score,
            }),
            sample_comparisons: self.comparisons,
            sample_comparison_budget: self.budget,
            phase: self.phase,
        }
    }
}

/// Pixel-level frame difference summary between two same-sized RGBA frames.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameDiff {
    pub changed_pixels: u64,
    pub sampled_pixels: u64,
    pub changed_ratio: f64,
    pub mean_abs_diff: f64,
    pub changed_bounds: Option<(u32, u32, u32, u32)>,
}

/// Decode the first PNG frame into RGBA8 pixels and validate the stream end.
/// Later animation frames are not decoded into returned pixels.
pub fn decode_png_bytes(bytes: &[u8]) -> Result<DecodedRgba, ProviderError> {
    decode_png_bytes_with_budget(bytes, MAX_PNG_DECODED_PLANE_BYTES)
}

pub(crate) fn decode_png_bytes_with_budget(
    bytes: &[u8],
    byte_budget: usize,
) -> Result<DecodedRgba, ProviderError> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|err| validation_error(format!("Invalid PNG template header: {err}")))?;

    let buffer_size = reader.output_buffer_size();
    if buffer_size == 0 {
        return Err(validation_error("PNG template decoded buffer size is zero."));
    }
    if buffer_size > byte_budget {
        return Err(png_plane_budget_error(
            buffer_size,
            None,
            byte_budget,
            (reader.info().width, reader.info().height),
            "decoded_buffer_budget",
            "canvas",
            false,
        ));
    }
    let mut buf = vec![0u8; buffer_size];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|err| validation_error(format!("Failed to decode PNG template frame: {err}")))?;
    reader
        .finish()
        .map_err(|err| validation_error(format!("Failed to finish PNG template stream: {err}")))?;
    if info.width == 0 || info.height == 0 {
        return Err(validation_error("PNG template has zero width or height."));
    }
    let rgba_byte_count = (info.width as usize)
        .checked_mul(info.height as usize)
        .and_then(|pixels| pixels.checked_mul(4));
    let rgba_size = rgba_byte_count
        .filter(|&size| size <= byte_budget)
        .ok_or_else(|| {
            png_plane_budget_error(
                buffer_size,
                rgba_byte_count,
                byte_budget,
                (info.width, info.height),
                "rgba_normalization_budget",
                "first_frame",
                true,
            )
        })?;
    let raw = &buf[..info.buffer_size()];
    let pixel_count = rgba_size / 4;

    let rgba = match info.color_type {
        png::ColorType::Rgba => {
            if raw.len() < rgba_size {
                return Err(validation_error("Truncated RGBA PNG frame."));
            }
            buf.truncate(rgba_size);
            buf
        }
        png::ColorType::Rgb => {
            if raw.len() < pixel_count * 3 {
                return Err(validation_error("Truncated RGB PNG frame."));
            }
            let mut out = Vec::with_capacity(rgba_size);
            for chunk in raw[..pixel_count * 3].as_chunks::<3>().0 {
                out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
            out
        }
        png::ColorType::Grayscale => {
            if raw.len() < pixel_count {
                return Err(validation_error("Truncated grayscale PNG frame."));
            }
            let mut out = Vec::with_capacity(rgba_size);
            for &g in &raw[..pixel_count] {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            if raw.len() < pixel_count * 2 {
                return Err(validation_error("Truncated grayscale-alpha PNG frame."));
            }
            let mut out = Vec::with_capacity(rgba_size);
            for chunk in raw[..pixel_count * 2].as_chunks::<2>().0 {
                out.extend_from_slice(&[chunk[0], chunk[0], chunk[0], chunk[1]]);
            }
            out
        }
        png::ColorType::Indexed => {
            return Err(validation_error(
                "Unsupported indexed PNG color type after EXPAND transform.",
            ));
        }
    };

    Ok(DecodedRgba {
        width: info.width,
        height: info.height,
        rgba,
    })
}

fn png_plane_budget_error(
    buffer_size: usize,
    rgba_byte_count: Option<usize>,
    byte_budget: usize,
    dimensions: (u32, u32),
    stage: &'static str,
    dimensions_scope: &'static str,
    frame_decoded: bool,
) -> ProviderError {
    let message = format!("PNG {stage} exceeds the {byte_budget}-byte decoded-plane budget.");
    let payload = json!({
        "ok": false,
        "code": "budget_exceeded",
        "message": message,
        "degradedReason": "png_decoded_plane_budget_exceeded",
        "pngDecodeStage": stage,
        "pngDecodedBufferByteCount": buffer_size,
        "pngRgbaByteCount": rgba_byte_count,
        "pngRgbaByteBudget": byte_budget,
        "pngDimensions": { "width": dimensions.0, "height": dimensions.1 },
        "pngDimensionsScope": dimensions_scope,
        "pngFrameDecoded": frame_decoded,
        "pngStreamEndValidated": frame_decoded,
        "pngRgbaNormalizationCompleted": false,
        "pngOverBudgetPlaneAllocationAttempted": false,
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    ProviderError::new("budget_exceeded", message, payload)
}

/// Load a PNG template from `query.templateBase64` or `query.templatePath`.
/// A template must contain at least one pixel whose alpha is at least 128.
pub fn decode_template_from_query(query: &JsonObject) -> Result<DecodedRgba, ProviderError> {
    decode_template_from_query_with_png_budget(query, MAX_TEMPLATE_FILE_BYTES as usize)
}

enum TemplateSource<'a> {
    Base64(&'a str),
    File(&'a Path),
}

fn template_source(query: &JsonObject) -> Result<TemplateSource<'_>, ProviderError> {
    if let Some(b64_value) = query.get("templateBase64") {
        let Some(b64_raw) = b64_value.as_str() else {
            return Err(image_input_validation_error(
                "$.query.templateBase64",
                "template_png_input_failed",
                "query.templateBase64 must be a non-empty string.",
            ));
        };
        let trimmed = b64_raw.trim();
        if trimmed.is_empty() {
            return Err(image_input_validation_error(
                "$.query.templateBase64",
                "template_png_input_failed",
                "query.templateBase64 must not be empty.",
            ));
        }
        return Ok(TemplateSource::Base64(trimmed));
    }

    if let Some(path_value) = query.get("templatePath") {
        let Some(path_str) = path_value.as_str() else {
            return Err(image_input_validation_error(
                "$.query.templatePath",
                "template_png_input_failed",
                "query.templatePath must be a non-empty string.",
            ));
        };
        let trimmed = path_str.trim();
        if trimmed.is_empty() {
            return Err(image_input_validation_error(
                "$.query.templatePath",
                "template_png_input_failed",
                "query.templatePath must not be empty.",
            ));
        }
        return Ok(TemplateSource::File(Path::new(trimmed)));
    }

    Err(image_input_validation_error(
        "$.query",
        "template_png_input_missing",
        "Image query requires either query.templateBase64 or query.templatePath.",
    ))
}

/// Validate workflow arguments without reading files, decoding a template or capturing a frame.
pub(crate) fn check_image_query(query: &JsonObject) -> Result<(), ProviderError> {
    parse_region(query)?;
    template_source(query)?;
    Ok(())
}

fn decode_template_from_query_with_png_budget(
    query: &JsonObject,
    byte_budget: usize,
) -> Result<DecodedRgba, ProviderError> {
    match template_source(query)? {
        TemplateSource::Base64(trimmed) => {
            let payload = trimmed.strip_prefix("data:image/png;base64,").unwrap_or(trimmed);
            let bytes = decode_template_png_base64(payload, byte_budget)?;
            validate_template_png(&bytes, "base64", byte_budget)
        }
        TemplateSource::File(path) => {
            let file = File::open(path).map_err(|err| {
                template_png_input_error(
                    "validation_failed",
                    format!("Unable to read templatePath: {err}"),
                    "file",
                    "file_open",
                    byte_budget,
                    json!({
                        "templatePngReadAttempted": false,
                        "templatePngReadCompleted": false,
                        "templatePngBytesRead": 0,
                    }).as_object().cloned().unwrap_or_default(),
                )
            })?;
            let meta = file.metadata().map_err(|err| {
                template_png_input_error(
                    "validation_failed",
                    format!("Unable to read templatePath metadata: {err}"),
                    "file",
                    "file_metadata",
                    byte_budget,
                    json!({
                        "templatePngReadAttempted": false,
                        "templatePngReadCompleted": false,
                        "templatePngBytesRead": 0,
                    }).as_object().cloned().unwrap_or_default(),
                )
            })?;
            if meta.len() > byte_budget as u64 {
                return Err(template_png_input_error(
                    "budget_exceeded",
                    format!("Template file exceeds maximum size ({byte_budget} bytes)."),
                    "file",
                    "file_metadata",
                    byte_budget,
                    json!({
                        "templatePngFileBytesReported": meta.len(),
                        "templatePngReadAttempted": false,
                        "templatePngReadCompleted": false,
                        "templatePngBytesRead": 0,
                    }).as_object().cloned().unwrap_or_default(),
                ));
            }
            let bytes = read_template_png(file, byte_budget)?;
            validate_template_png(&bytes, "file", byte_budget)
        }
    }
}

fn read_template_png<R: Read>(
    reader: R,
    byte_budget: usize,
) -> Result<Vec<u8>, ProviderError> {
    let mut bytes = Vec::new();
    let read = reader
        .take((byte_budget as u64).saturating_add(1))
        .read_to_end(&mut bytes);
    let (code, message) = match read {
        Err(err) => ("validation_failed", format!("Unable to read templatePath: {err}")),
        Ok(_) if bytes.len() > byte_budget => (
            "budget_exceeded",
            format!("Template PNG exceeds the {byte_budget} byte budget; read a {} byte prefix.", bytes.len()),
        ),
        Ok(_) => return Ok(bytes),
    };
    Err(template_png_input_error(
        code,
        message,
        "file",
        "file_read",
        byte_budget,
        json!({
            "templatePngReadAttempted": true,
            "templatePngReadCompleted": false,
            "templatePngBytesRead": bytes.len(),
        }).as_object().cloned().unwrap_or_default(),
    ))
}

fn decode_template_png_base64(
    payload: &str,
    byte_budget: usize,
) -> Result<Vec<u8>, ProviderError> {
    let max_encoded_bytes = base64::encoded_len(byte_budget, true)
        .ok_or_else(|| validation_error("Template PNG byte budget is too large."))?;
    if payload.len() > max_encoded_bytes {
        return Err(template_png_input_error(
            "budget_exceeded",
            format!("Encoded template PNG exceeds the {byte_budget} byte decoded-data budget."),
            "base64",
            "base64_size_check",
            byte_budget,
            json!({
                "templatePngEncodedByteCount": payload.len(),
                "templatePngDecodeBufferByteCount": 0,
                "templatePngBytesDecoded": null,
                "templatePngDecodeCompleted": false,
            }).as_object().cloned().unwrap_or_default(),
        ));
    }
    // A bounded sentinel also handles padding without rejecting an exact-size input.
    let buffer_size = base64::decoded_len_estimate(payload.len()).min(byte_budget.saturating_add(1));
    let mut bytes = vec![0; buffer_size];
    let (code, message, decoded_count, decode_completed) =
        match base64::engine::general_purpose::STANDARD.decode_slice(payload, &mut bytes) {
            Ok(count) if count <= byte_budget => {
                bytes.truncate(count);
                return Ok(bytes);
            }
            Ok(count) => (
                "budget_exceeded",
                format!("Template PNG exceeds the {byte_budget} byte budget; decoded {count} bytes."),
                Some(count),
                true,
            ),
            Err(base64::DecodeSliceError::OutputSliceTooSmall) => (
                "budget_exceeded",
                format!("Template PNG does not fit the {byte_budget} byte decoded-data budget."),
                None,
                false,
            ),
            Err(base64::DecodeSliceError::DecodeError(err)) => (
                "validation_failed",
                format!("Invalid base64 in templateBase64: {err}"),
                None,
                false,
            ),
        };
    Err(template_png_input_error(
        code,
        message,
        "base64",
        "base64_decode",
        byte_budget,
        json!({
            "templatePngEncodedByteCount": payload.len(),
            "templatePngDecodeBufferByteCount": buffer_size,
            "templatePngBytesDecoded": decoded_count,
            "templatePngDecodeCompleted": decode_completed,
        }).as_object().cloned().unwrap_or_default(),
    ))
}

fn template_png_input_error(
    code: &'static str,
    message: impl Into<String>,
    source: &'static str,
    stage: &'static str,
    byte_budget: usize,
    progress: JsonObject,
) -> ProviderError {
    let message = message.into();
    let mut payload = json!({
        "ok": false,
        "code": code,
        "message": message,
        "route": "image-template",
        "degradedReason": if code == "budget_exceeded" {
            "template_png_byte_budget_exceeded"
        } else {
            "template_png_input_failed"
        },
        "templatePngSource": source,
        "templatePngStage": stage,
        "templatePngByteBudget": byte_budget,
        "templatePngValidationAttempted": false,
    }).as_object().cloned().unwrap_or_default();
    payload.extend(progress);
    mark_image_preflight_failure(&mut payload);
    ProviderError::new(code, message, payload)
}

fn validate_template_png(
    bytes: &[u8],
    source: &'static str,
    byte_budget: usize,
) -> Result<DecodedRgba, ProviderError> {
    decode_png_bytes(bytes).and_then(|decoded| {
        if decoded.rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[3] >= 128) {
            return Ok(decoded);
        }
        let mut error = validation_error(
            "PNG template must contain at least one pixel with alpha >= 128.",
        );
        error.payload.extend(json!({
            "degradedReason": "template_mask_empty",
            "templatePngStage": "mask_validation",
            "templateMaskAlphaThreshold": 128,
            "templateMaskIncludedPixelCount": 0,
            "templateMaskValidationAttempted": true,
            "templateMaskValidated": false,
        }).as_object().cloned().unwrap_or_default());
        Err(error)
    }).map_err(|mut error| {
        error.payload.entry("route".to_string()).or_insert(json!("image-template"));
        error.payload.entry("degradedReason".to_string())
            .or_insert(json!("template_png_validation_failed"));
        error.payload.insert("templatePngSource".to_string(), json!(source));
        error.payload.entry("templatePngStage".to_string()).or_insert(json!("png_validation"));
        error.payload.insert("templatePngByteBudget".to_string(), json!(byte_budget));
        error.payload.insert("templatePngValidationAttempted".to_string(), json!(true));
        if source == "file" {
            error.payload.insert("templatePngBytesRead".to_string(), json!(bytes.len()));
            error.payload.insert("templatePngReadAttempted".to_string(), json!(true));
            error.payload.insert("templatePngReadCompleted".to_string(), json!(true));
        } else {
            error.payload.insert("templatePngBytesDecoded".to_string(), json!(bytes.len()));
            error.payload.insert("templatePngDecodeCompleted".to_string(), json!(true));
        }
        mark_image_preflight_failure(&mut error.payload);
        error
    })
}

fn image_search_area(
    frame_w: u32, frame_h: u32, region: Option<(u32, u32, u32, u32)>,
) -> (u32, u32, u32, u32) {
    let (x, y, w, h) = region.unwrap_or((0, 0, frame_w, frame_h));
    let left = x.min(frame_w);
    let top = y.min(frame_h);
    (left, top, w.min(frame_w - left), h.min(frame_h - top))
}

/// A search with no possible template origin must not satisfy image_absent.
#[cfg(windows)]
fn validate_template_fit(
    template: &DecodedRgba, region: Option<(u32, u32, u32, u32)>, frame: Option<(u32, u32)>,
) -> Result<(), ProviderError> {
    let (_, _, width, height) = match frame {
        Some((w, h)) => image_search_area(w, h, region),
        None => match region {
            Some(area) => area,
            None => return Ok(()),
        },
    };
    if template.width <= width && template.height <= height {
        return Ok(());
    }
    let mut error = validation_error("The search area cannot contain the entire image template.");
    let payload = &mut error.payload;
    if frame.is_none() {
        mark_image_preflight_failure(payload);
    }
    payload.insert("degradedReason".into(), json!("image_template_does_not_fit"));
    payload.insert("inputPath".into(), json!(if region.is_some() { "$.query.region" } else { "$.query" }));
    payload.insert("templateDimensions".into(), json!({"width":template.width,"height":template.height}));
    payload.insert("searchDimensions".into(), json!({"width":width,"height":height}));
    payload.insert("imageMatch".into(), template_search_evidence(
        0, MAX_TEMPLATE_SAMPLE_COMPARISONS, TemplateSearchPhase::NotStarted, None, false,
    ));
    Err(error)
}

/// Coarse-to-fine normalized absolute-difference template matching over RGBA8 buffers.
///
/// Template pixels with `alpha < 128` are treated as transparent mask pixels and skipped.
/// Returns the highest-scoring match whose similarity score (`0.0..=1.0`) is `>= min_score`.
/// An exact perfect match completes immediately; tied locations have no positional guarantee.
/// A non-perfect result requires a complete exact search. All search phases share a
/// sample-pixel comparison budget; exhaustion returns an incomplete search, not absence.
#[allow(clippy::too_many_arguments)]
pub fn find_template_in_frame(
    frame_rgba: &[u8],
    frame_w: u32,
    frame_h: u32,
    tpl_rgba: &[u8],
    tpl_w: u32,
    tpl_h: u32,
    min_score: f64,
    region: Option<(u32, u32, u32, u32)>,
) -> Result<TemplateSearchResult, TemplateSearchBudgetExceeded> {
    find_template_in_frame_with_budget(
        frame_rgba, frame_w, frame_h, tpl_rgba, tpl_w, tpl_h, min_score, region,
        MAX_TEMPLATE_SAMPLE_COMPARISONS,
    )
}

#[allow(clippy::too_many_arguments)]
fn find_template_in_frame_with_budget(
    frame_rgba: &[u8], frame_w: u32, frame_h: u32, tpl_rgba: &[u8], tpl_w: u32, tpl_h: u32,
    min_score: f64, region: Option<(u32, u32, u32, u32)>, sample_comparison_budget: u64,
) -> Result<TemplateSearchResult, TemplateSearchBudgetExceeded> {
    let mut work = TemplateSearchWork {
        frame_rgba,
        frame_width: frame_w as usize,
        comparisons: 0,
        budget: sample_comparison_budget,
        phase: TemplateSearchPhase::NotStarted,
        best_candidate_score: None,
    };
    if frame_w == 0 || frame_h == 0 || tpl_w == 0 || tpl_h == 0 {
        return Ok(work.finish(None, tpl_w, tpl_h));
    }
    if tpl_w > frame_w || tpl_h > frame_h {
        return Ok(work.finish(None, tpl_w, tpl_h));
    }
    let frame_needed = (frame_w as usize).saturating_mul(frame_h as usize).saturating_mul(4);
    let tpl_needed = (tpl_w as usize).saturating_mul(tpl_h as usize).saturating_mul(4);
    if frame_rgba.len() < frame_needed || tpl_rgba.len() < tpl_needed {
        return Ok(work.finish(None, tpl_w, tpl_h));
    }

    let (rx, ry, rw, rh) = image_search_area(frame_w, frame_h, region);

    if rw < tpl_w || rh < tpl_h {
        return Ok(work.finish(None, tpl_w, tpl_h));
    }

    let max_x = rx + rw - tpl_w;
    let max_y = ry + rh - tpl_h;

    let min_dim = tpl_w.min(tpl_h);
    let use_sparse_samples = min_dim >= 24;
    let search_step: u32 = if use_sparse_samples {
        4
    } else if min_dim >= 12 {
        2
    } else {
        1
    };
    let mut exact_samples: Vec<(u32, u32, u8, u8, u8)> = Vec::new();
    let mut sparse_samples = Vec::new();

    for ty in 0..tpl_h {
        let row_off = (ty as usize) * (tpl_w as usize) * 4;
        for tx in 0..tpl_w {
            let off = row_off + (tx as usize) * 4;
            let a = tpl_rgba[off + 3];
            if a < 128 {
                continue;
            }
            let r = tpl_rgba[off];
            let g = tpl_rgba[off + 1];
            let b = tpl_rgba[off + 2];
            exact_samples.push((tx, ty, r, g, b));
            if use_sparse_samples && tx % 2 == 0 && ty % 2 == 0 {
                sparse_samples.push((tx, ty, r, g, b));
            }
        }
    }

    if exact_samples.is_empty() {
        return Ok(work.finish(None, tpl_w, tpl_h));
    }
    let clamp_min_score = min_score.clamp(0.0, 1.0);

    if search_step == 1 {
        work.phase = TemplateSearchPhase::Direct;
        let max_possible = (exact_samples.len() as u64) * 3 * 255;
        let mut best: Option<(u32, u32, f64)> = None;
        let mut best_floor = clamp_min_score;

        for oy in ry..=max_y {
            for ox in rx..=max_x {
                let max_err = ((1.0 - best_floor) * max_possible as f64).ceil() as u64;
                if let Some(score) = work.evaluate(ox, oy, &exact_samples, max_err)?
                    && score >= best_floor
                {
                    best = Some((ox, oy, score));
                    best_floor = score;
                    work.best_candidate_score = Some(score);
                    if score == 1.0 {
                        return Ok(work.finish(best, tpl_w, tpl_h));
                    }
                }
            }
        }
        return Ok(work.finish(best, tpl_w, tpl_h));
    }

    const TOP_K: usize = 8;
    let coarse_samples = if !use_sparse_samples {
        exact_samples.as_slice()
    } else if sparse_samples.is_empty() {
        &exact_samples[..1]
    } else {
        &sparse_samples
    };
    // The grid skips origins, but its samples can still cover the entire alpha mask.
    let grid_scores_are_exact = coarse_samples.len() == exact_samples.len();
    let coarse_floor = (clamp_min_score - 0.15).max(0.0);
    let coarse_max_possible = (coarse_samples.len() as u64) * 3 * 255;
    let coarse_max_err = ((1.0 - coarse_floor) * coarse_max_possible as f64).ceil() as u64;
    let mut top_candidates: Vec<(u32, u32, f64)> = Vec::with_capacity(TOP_K + 1);

    work.phase = TemplateSearchPhase::Coarse;
    let mut oy = ry;
    while oy <= max_y {
        let mut ox = rx;
        while ox <= max_x {
            if let Some(score) = work.evaluate(ox, oy, coarse_samples, coarse_max_err)? {
                if grid_scores_are_exact && score == 1.0 {
                    return Ok(work.finish(Some((ox, oy, score)), tpl_w, tpl_h));
                }
                let should_insert = top_candidates.len() < TOP_K
                    || top_candidates.last().is_some_and(|c| score > c.2);
                if should_insert {
                    top_candidates.push((ox, oy, score));
                    top_candidates
                        .sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
                    if top_candidates.len() > TOP_K {
                        top_candidates.truncate(TOP_K);
                    }
                }
            }
            ox = ox.saturating_add(search_step);
        }
        oy = oy.saturating_add(search_step);
    }

    let exact_max_possible = (exact_samples.len() as u64) * 3 * 255;
    let mut best: Option<(u32, u32, f64)> = None;
    let mut best_floor = clamp_min_score;

    work.phase = TemplateSearchPhase::Refinement;
    for (index, &(cx, cy, _)) in top_candidates.iter().enumerate() {
        let x0 = cx.saturating_sub(search_step).max(rx);
        let y0 = cy.saturating_sub(search_step).max(ry);
        let x1 = cx.saturating_add(search_step).min(max_x);
        let y1 = cy.saturating_add(search_step).min(max_y);

        for fy in y0..=y1 {
            for fx in x0..=x1 {
                // Earlier refinement squares used the same samples and a no-higher floor.
                // Keep the final row-major pass intact for deterministic score ties.
                if top_candidates[..index].iter().any(|&(x, y, _)| {
                    x.abs_diff(fx) <= search_step && y.abs_diff(fy) <= search_step
                }) {
                    continue;
                }
                let max_err = ((1.0 - best_floor) * exact_max_possible as f64).ceil() as u64;
                if let Some(score) = work.evaluate(fx, fy, &exact_samples, max_err)?
                    && score >= best_floor
                {
                    best = Some((fx, fy, score));
                    best_floor = score;
                    work.best_candidate_score = Some(score);
                    if score == 1.0 {
                        return Ok(work.finish(best, tpl_w, tpl_h));
                    }
                }
            }
        }
    }

    // The coarse grid, sparse scores and shortlist cannot establish absence or
    // a global maximum. Retain the fast path only for an exact perfect match.
    work.phase = TemplateSearchPhase::Exact;
    for fy in ry..=max_y {
        for fx in rx..=max_x {
            let max_err = ((1.0 - best_floor) * exact_max_possible as f64).ceil() as u64;
            if let Some(score) = work.evaluate(fx, fy, &exact_samples, max_err)?
                && score >= best_floor
            {
                best = Some((fx, fy, score));
                best_floor = score;
                work.best_candidate_score = Some(score);
                if score == 1.0 {
                    return Ok(work.finish(best, tpl_w, tpl_h));
                }
            }
        }
    }

    Ok(work.finish(best, tpl_w, tpl_h))
}

/// Compute pixel-level difference between two RGBA8 frames of equal dimensions.
pub fn compute_frame_diff(
    a_rgba: &[u8],
    b_rgba: &[u8],
    width: u32,
    height: u32,
    channel_threshold: u8,
) -> FrameDiff {
    let pixel_count = (width as usize).saturating_mul(height as usize);
    let max_pixels = pixel_count.min(a_rgba.len() / 4).min(b_rgba.len() / 4);
    if max_pixels == 0 || width == 0 || height == 0 {
        return FrameDiff {
            changed_pixels: 0,
            sampled_pixels: 0,
            changed_ratio: 0.0,
            mean_abs_diff: 0.0,
            changed_bounds: None,
        };
    }

    let stride = (width as usize).saturating_mul(4);
    diff_rows(
        a_rgba[..max_pixels * 4].chunks(stride).zip(b_rgba[..max_pixels * 4].chunks(stride)),
        0, 0, channel_threshold,
    )
}

#[cfg(windows)]
pub(crate) fn compute_region_diff(
    a: &crate::providers::screenshot::InMemoryFrame,
    b: &crate::providers::screenshot::InMemoryFrame,
    region: crate::providers::screenshot::CaptureRegion,
    channel_threshold: u8,
) -> Result<FrameDiff, ProviderError> {
    let rows = region.rows(a)?.zip(region.rows(b)?);
    Ok(diff_rows(rows, region.left, region.top, channel_threshold))
}

fn diff_rows<'a>(
    rows: impl Iterator<Item = (&'a [u8], &'a [u8])>,
    left: u32, top: u32, channel_threshold: u8,
) -> FrameDiff {
    let thresh = channel_threshold as u32;
    let mut sampled = 0u64;
    let mut changed_pixels: u64 = 0;
    let mut total_abs_diff: u64 = 0;
    let mut min_x = u32::MAX;
    let mut min_y = u32::MAX;
    let mut max_x = 0u32;
    let mut max_y = 0u32;

    for (row, (a, b)) in rows.enumerate() {
        let y = top + row as u32;
        sampled += (a.len() / 4) as u64;
        for (column, (a, b)) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0).enumerate() {
            let dr = u32::from(a[0].abs_diff(b[0]));
            let dg = u32::from(a[1].abs_diff(b[1]));
            let db = u32::from(a[2].abs_diff(b[2]));
            total_abs_diff += u64::from(dr + dg + db);
            if dr.max(dg).max(db) >= thresh {
                changed_pixels += 1;
                let x = left + column as u32;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }

    let changed_ratio = changed_pixels as f64 / sampled as f64;
    let mean_abs_diff = total_abs_diff as f64 / (sampled as f64 * 3.0);
    let changed_bounds = if changed_pixels > 0 {
        Some((min_x, min_y, max_x - min_x + 1, max_y - min_y + 1))
    } else {
        None
    };

    FrameDiff {
        changed_pixels,
        sampled_pixels: sampled,
        changed_ratio,
        mean_abs_diff,
        changed_bounds,
    }
}

pub(crate) fn parse_min_score_value(value: &Value) -> Result<f64, &'static str> {
    value
        .as_f64()
        .filter(|score| (0.1..=1.0).contains(score))
        .ok_or("query.minScore must be a number between 0.1 and 1.0; omit it to use 0.9.")
}

fn parse_min_score(query: &JsonObject) -> Result<f64, ProviderError> {
    let Some(value) = query.get("minScore") else {
        return Ok(0.9);
    };
    parse_min_score_value(value).map_err(|message| {
        let mut error =
            image_query_validation_error("$.query.minScore", "image_min_score_invalid", message);
        error
            .payload
            .insert("minScoreValidationAttempted".to_string(), json!(true));
        error
            .payload
            .insert("minScoreValidated".to_string(), json!(false));
        error
    })
}

fn parse_region(
    query: &JsonObject,
) -> Result<Option<(u32, u32, u32, u32)>, ProviderError> {
    let Some(value) = query.get("region") else {
        return Ok(None);
    };
    let region = value.as_object().ok_or_else(|| {
        image_region_validation_error(
            "$.query.region",
            "query.region must be an object with left, top, width and height.",
        )
    })?;
    let read = |field: &str, minimum: u32| -> Result<u32, ProviderError> {
        region.get(field)
            .and_then(Value::as_u64)
            .and_then(|number| u32::try_from(number).ok())
            .filter(|number| *number >= minimum)
            .ok_or_else(|| image_region_validation_error(
                &format!("$.query.region.{field}"),
                format!("query.region.{field} must be an integer between {minimum} and {}.", u32::MAX),
            ))
    };
    Ok(Some((read("left", 0)?, read("top", 0)?, read("width", 1)?, read("height", 1)?)))
}

fn image_region_validation_error(
    input_path: &str,
    message: impl Into<String>,
) -> ProviderError {
    let mut error = image_query_validation_error(input_path, "image_region_invalid", message);
    error.payload.insert("regionValidationAttempted".to_string(), json!(true));
    error.payload.insert("regionValidated".to_string(), json!(false));
    error
}

fn image_query_validation_error(
    input_path: &str,
    reason: &str,
    message: impl Into<String>,
) -> ProviderError {
    let mut error = validation_error(message);
    error.payload.insert("inputPath".to_string(), json!(input_path));
    error.payload.insert("degradedReason".to_string(), json!(reason));
    error.payload.insert("route".to_string(), json!("none"));
    for key in ["templatePngReadAttempted", "templatePngDecodeAttempted", "templatePngValidationAttempted"] {
        error.payload.insert(key.to_string(), json!(false));
    }
    mark_image_preflight_failure(&mut error.payload);
    error
}

fn mark_image_preflight_failure(payload: &mut JsonObject) {
    mark_capture_not_attempted(payload);
    payload.insert("observationStatus".to_string(), json!("unavailable"));
    for key in [
        "minimizedWakeAttempted", "minimizedWakeApplied", "wokeFromMinimized", "dispatched",
        "verified", "observationCompleted", "intrusiveFallbackRequired",
    ] {
        payload.insert(key.to_string(), json!(false));
    }
}

fn image_input_validation_error(
    input_path: &str,
    reason: &str,
    message: impl Into<String>,
) -> ProviderError {
    let mut error = image_query_validation_error(input_path, reason, message);
    error.payload.insert("route".to_string(), json!("image-template"));
    error
}

fn validation_error(message: impl Into<String>) -> ProviderError {
    let msg = message.into();
    let mut payload = JsonObject::new();
    payload.insert("ok".to_string(), json!(false));
    payload.insert("code".to_string(), json!("validation_failed"));
    payload.insert("message".to_string(), json!(msg));
    ProviderError::new("validation_failed", msg, payload)
}

#[cfg(windows)]
pub fn image_find_in_window(query: &JsonObject) -> Result<JsonObject, ProviderError> {
    ImageQuery::new(query).find(VisualCapture::Single)
}

#[cfg(windows)]
pub(crate) struct ImageQuery<'a> {
    query: &'a JsonObject,
    template: Option<DecodedRgba>,
}

#[cfg(windows)]
impl<'a> ImageQuery<'a> {
    pub(crate) fn new(query: &'a JsonObject) -> Self {
        Self { query, template: None }
    }

    pub(crate) fn find(&mut self, target: VisualCapture<'_>) -> Result<JsonObject, ProviderError> {
        let before = crate::providers::window::SessionSnapshot::capture();
        let result = image_find_in_window_dispatch(self, target);
        let observation = crate::providers::window::SessionSnapshot::capture().observation_since(before);
        complete_image_find_in_window(result, observation)
    }

    // Load only after query validation. Each wait owns one immutable template, even for a mutable file.
    fn template(&mut self) -> Result<&DecodedRgba, ProviderError> {
        if let Some(ref template) = self.template {
            return Ok(template);
        }
        let decoded = decode_template_from_query(self.query)?;
        Ok(self.template.insert(decoded))
    }
}

#[cfg(windows)]
fn complete_image_find_in_window(
    mut result: Result<JsonObject, ProviderError>,
    observation: SessionObservation,
) -> Result<JsonObject, ProviderError> {
    let payload = match &mut result {
        Ok(payload) => payload,
        Err(err) => {
            err.payload.entry("route".to_string()).or_insert(json!("image-template"));
            err.payload.entry("observationCompleted".to_string()).or_insert(json!(false));
            err.payload.entry("observationStatus".to_string()).or_insert(json!("unavailable"));
            &mut err.payload
        }
    };
    mark_image_observation(payload);
    let route_safe = payload.get("backgroundSafe").and_then(Value::as_bool).unwrap_or(true);
    observation.attach_with_prior(payload, route_safe);
    if let Some(target) = payload.get_mut("target").and_then(Value::as_object_mut) {
        mark_image_observation(target);
        observation.attach_with_prior(target, route_safe);
    }
    result
}

#[cfg(windows)]
fn mark_image_observation(payload: &mut JsonObject) {
    payload.insert("dispatched".to_string(), json!(false));
    payload.insert("verified".to_string(), json!(false));
    payload.insert("visualChangeObserved".to_string(), Value::Null);
}

#[cfg(windows)]
fn image_find_in_window_dispatch(
    image: &mut ImageQuery<'_>, target: VisualCapture<'_>,
) -> Result<JsonObject, ProviderError> {
    let started = Instant::now();
    let query = image.query;
    let Some(window_handle_hash) = query
        .get("windowHandleHash")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    else {
        return Err(image_input_validation_error(
            "$.query.windowHandleHash",
            "image_window_handle_hash_invalid",
            "Image target.resolve requires query.windowHandleHash.",
        ));
    };

    let capture_options = CaptureOptions::for_visual_query(query)?;
    let min_score = parse_min_score(query)?;
    let region = parse_region(query)?;
    let template = image.template()?;
    // Check explicit dimensions before any capture or optional wake. Recheck the
    // intersection on every wait sample: the window can shrink between frames.
    validate_template_fit(template, region, None)?;

    let frame = target.capture(window_handle_hash, capture_options)?;
    validate_template_fit(template, region, Some((frame.width, frame.height))).map_err(|mut error| {
        let mut capture = JsonObject::new();
        frame.attach_capture_evidence(&mut capture);
        if let Some(reason) = capture.remove("degradedReason") {
            capture.insert("captureDegradedReason".into(), reason);
        }
        error.payload.extend(capture);
        error
    })?;
    let search = find_template_in_frame(
        &frame.rgba,
        frame.width,
        frame.height,
        &template.rgba,
        template.width,
        template.height,
        min_score,
        region,
    ).map_err(|budget| {
        let mut payload = JsonObject::new();
        frame.attach_capture_evidence(&mut payload);
        payload.insert("minScore".to_string(), json!(min_score));
        payload.insert("latencyMs".to_string(), json!(started.elapsed().as_millis() as u64));
        budget.into_provider_error(payload)
    })?;
    let image_match = search.evidence();
    let Some(matched) = search.matched else {
        let mut payload = JsonObject::new();
        payload.insert("ok".to_string(), json!(false));
        payload.insert("code".to_string(), json!("target_not_found"));
        payload.insert("route".to_string(), json!("image-template"));
        frame.attach_capture_evidence(&mut payload);
        payload.insert("observationCompleted".to_string(), json!(true));
        payload.insert("observationStatus".to_string(), json!("not_found"));
        payload.insert("imageMatch".to_string(), image_match);
        payload.insert("minScore".to_string(), json!(min_score));
        payload.insert(
            "message".to_string(),
            json!("Template image was not found above minScore in the window frame."),
        );
        return Err(ProviderError::new(
            "target_not_found",
            "Template image was not found above minScore in the window frame.",
            payload,
        ));
    };

    let screen_left = frame.left.saturating_add(matched.left);
    let screen_top = frame.top.saturating_add(matched.top);
    let screen_right = screen_left.saturating_add(matched.width as i32);
    let screen_bottom = screen_top.saturating_add(matched.height as i32);
    let target_id = format!("image:{}", trace_id());

    let mut target = JsonObject::new();
    target.insert("targetId".to_string(), json!(target_id));
    target.insert("kind".to_string(), json!("image"));
    target.insert("route".to_string(), json!("image-template"));
    target.insert("windowHandleHash".to_string(), json!(window_handle_hash));
    target.insert(
        "bounds".to_string(),
        Value::Object(bounds_object(
            screen_left,
            screen_top,
            screen_right,
            screen_bottom,
        )),
    );
    target.insert(
        "localBounds".to_string(),
        Value::Object(bounds_object(
            matched.left,
            matched.top,
            matched.left.saturating_add(matched.width as i32),
            matched.top.saturating_add(matched.height as i32),
        )),
    );
    target.insert("score".to_string(), json!(matched.score));
    target.insert("imageMatch".to_string(), image_match.clone());
    frame.attach_capture_evidence(&mut target);

    let mut payload = JsonObject::new();
    payload.insert("ok".to_string(), json!(true));
    payload.insert("target".to_string(), Value::Object(target));
    payload.insert("score".to_string(), json!(matched.score));
    payload.insert("route".to_string(), json!("image-template"));
    payload.insert("imageMatch".to_string(), image_match);
    frame.attach_capture_evidence(&mut payload);
    payload.insert("observationCompleted".to_string(), json!(true));
    payload.insert("observationStatus".to_string(), json!("found"));
    payload.insert(
        "latencyMs".to_string(),
        json!(started.elapsed().as_millis() as u64),
    );
    Ok(payload)
}

#[cfg(not(windows))]
pub fn image_find_in_window(_query: &JsonObject) -> Result<JsonObject, ProviderError> {
    Err(ProviderError::unavailable(
        "Image template matching over windows requires Windows.",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn image_template_fit_checks_the_intersection_on_each_frame() {
        let template = DecodedRgba { width: 2, height: 3, rgba: vec![255; 24] };
        let region = Some((3, 4, u32::MAX, u32::MAX));
        for area in [None, region] {
            validate_template_fit(&template, area, None).unwrap();
            validate_template_fit(&template, area, Some((5, 7))).unwrap();
        }
        for (area, frame, width, height) in [
            (region, (4, 7), 1, 3), (region, (5, 6), 2, 2), (region, (2, 2), 0, 0),
            (None, (1, 3), 1, 3), (None, (2, 2), 2, 2),
        ] {
            let err = validate_template_fit(&template, area, Some(frame)).unwrap_err();
            assert_eq!(err.code, "validation_failed");
            assert_eq!(err.payload["searchDimensions"], json!({"width":width, "height":height}));
            assert_eq!(err.payload["inputPath"], if area.is_some() { "$.query.region" } else { "$.query" });
            assert!(!err.payload.contains_key("captureAttempted"));
        }
    }

    #[cfg(windows)]
    #[test]
    fn image_template_fit_rejects_impossible_regions_before_capture_or_wake() {
        let runtime = crate::runtime::Runtime::new(crate::types::RuntimeEnv::new());
        let png = encode_rgba_png(2, 1, &[10, 20, 30, 255, 40, 50, 60, 0]);
        let query = json!({
            "windowHandleHash":"not-a-window", "minimizedStrategy":"background_wake",
            "templateBase64":base64::engine::general_purpose::STANDARD.encode(png),
            "region":{"left":0,"top":0,"width":1,"height":1},
        });
        for (tool, args) in [
            ("target.resolve", json!({"kind":"image", "query":query})),
            ("observe.waitFor", json!({"condition":"image_present", "query":query,"evidenceLevel":"standard"})),
            ("observe.waitFor", json!({"condition":"image_absent", "query":query,"evidenceLevel":"debug"})),
        ] {
            let result = runtime.run_tool(tool, &args);
            assert_eq!(result["ok"], false);
            assert_eq!(result["error"]["code"], "validation_failed");
            assert_eq!(result["error"]["nextAction"], IMAGE_TEMPLATE_FIT_NEXT_ACTION);
            let ev = &result["evidence"];
            assert_eq!(ev["degradedReason"], "image_template_does_not_fit");
            assert_eq!(ev["templateDimensions"], json!({"width":2,"height":1}));
            assert_eq!(ev["searchDimensions"], json!({"width":1,"height":1}));
            for key in ["captureAttempted", "minimizedWakeAttempted", "observationCompleted", "dispatched", "verified"] {
                assert_eq!(ev[key], false, "{key}");
            }
            for key in ["attempted", "completed", "budgetExceeded"] {
                assert_eq!(ev["imageMatch"][key], false, "{key}");
            }
            assert_eq!(ev["imageMatch"]["sampleComparisons"], 0);
            if tool == "observe.waitFor" {
                assert_eq!(ev["matched"], false);
                assert_eq!(ev["conditionVerified"], false);
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn image_wait_pins_template_pixels_until_the_next_query() {
        let path = std::env::temp_dir().join(format!("wcm-wait-{}.png", trace_id()));
        let query = json!({"templatePath": path}).as_object().cloned().unwrap();
        let mut image = ImageQuery::new(&query);
        let first = [10, 20, 30, 255];
        let second = [80, 90, 100, 255];
        std::fs::write(&path, encode_rgba_png(1, 1, &first)).unwrap();
        let initial = image.template().map(|template| template.rgba.clone());
        std::fs::write(&path, encode_rgba_png(1, 1, &second)).unwrap();
        let repeated = image.template().map(|template| template.rgba.clone());
        let fresh = ImageQuery::new(&query).template().map(|template| template.rgba.clone());
        std::fs::remove_file(path).unwrap();
        assert_eq!(initial.unwrap(), first);
        assert_eq!(repeated.unwrap(), first);
        assert_eq!(fresh.unwrap(), second);
        assert_eq!(image.template().unwrap().rgba, first);
        let error = ImageQuery::new(&query).template().unwrap_err();
        assert_eq!(error.payload["templatePngStage"], "file_open");
        assert_eq!(error.payload["minimizedWakeAttempted"], false);
        assert_eq!(error.payload["minimizedWakeApplied"], false);
        assert_eq!(error.payload["captureAttempted"], false);
        assert_eq!(error.payload["verified"], false);
    }

    #[cfg(windows)]
    #[test]
    fn image_completion_keeps_inner_endpoints_and_capture_diagnostics() {
        for (foreground, cursor) in [
            (json!(false), Value::Null),
            (Value::Null, json!(false)),
            (Value::Null, json!(true)),
            (json!(true), Value::Null),
        ] {
            let prior = json!({
                "route": "image-template",
                "foregroundPreserved": foreground,
                "cursorPreserved": cursor,
                "backgroundSafe": false,
                "captureRoute": "wgc-d3d11",
                "wgcCleanup": {
                    "apiAcknowledged": true,
                    "resourceReleaseVerified": false,
                    "errors": [],
                },
                "wgcCleanupFailed": false,
                "minimizedStrategy": "background_wake",
                "minimizedWakeAttempted": true,
                "minimizedWakeApplied": true,
                "wokeFromMinimized": true,
                "windowMinimizedBefore": true,
                "windowMinimizedAfter": false,
                "windowStateChanged": true,
                "wakeZOrderAtBottom": null,
                "wakeForegroundPreserved": null,
                "wakeError": null,
                "degradedReason": "prior_capture_diagnostic",
            }).as_object().cloned().unwrap();
            let mut payload = prior.clone();
            payload.insert("target".to_string(), Value::Object(prior.clone()));
            payload.insert("observationCompleted".to_string(), json!(true));
            payload.insert("observationStatus".to_string(), json!("found"));

            let completed = complete_image_find_in_window(
                Ok(payload),
                SessionObservation {
                    foreground_preserved: Some(true),
                    cursor_preserved: Some(true),
                },
            ).unwrap();
            let target = completed["target"].as_object().unwrap();
            for (key, value) in prior {
                assert_eq!(completed.get(&key), Some(&value), "payload.{key}");
                assert_eq!(target.get(&key), Some(&value), "target.{key}");
            }
            assert_eq!(completed["observationCompleted"], json!(true));
            assert_eq!(completed["observationStatus"], json!("found"));
            for destination in [&completed, target] {
                assert_eq!(destination["dispatched"], json!(false));
                assert_eq!(destination["verified"], json!(false));
                assert_eq!(destination["visualChangeObserved"], Value::Null);
                assert!(destination.contains_key("visualChangeObserved"));
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn image_completion_preserves_capture_failure_and_invalid_strategy_diagnostics() {
        let mut native_error = ProviderError::unavailable("original capture cleanup failure");
        native_error.payload.extend(json!({
            "route": "capture",
            "captureRoute": "wgc-d3d11",
            "captureAttempted": true,
            "captureProduced": false,
            "captureOutputDelivered": false,
            "foregroundPreserved": false,
            "cursorPreserved": null,
            "backgroundSafe": false,
            "wgcCleanup": {
                "apiAcknowledged": false,
                "resourceReleaseVerified": false,
                "errors": [{
                    "resource": "synthetic.Close",
                    "hresult": "0x80004005",
                    "message": "original cleanup diagnostic",
                }],
            },
            "wgcCleanupFailed": true,
            "minimizedStrategy": "background_wake",
            "minimizedWakeAttempted": true,
            "minimizedWakeApplied": false,
            "windowMinimizedBefore": true,
            "windowMinimizedAfter": true,
            "windowStateChanged": false,
            "wakeError": "original wake diagnostic",
            "observationCompleted": false,
            "observationStatus": "unavailable",
            "degradedReason": "wgc_native_cleanup_failed",
        }).as_object().cloned().unwrap());
        let invalid_query = json!({
            "windowHandleHash": "synthetic-window",
            "minimizedStrategy": "invalid_strategy",
            "templateBase64": "invalid",
        }).as_object().cloned().unwrap();
        let strategy_error = image_find_in_window_dispatch(&mut ImageQuery::new(&invalid_query), VisualCapture::Single).unwrap_err();
        assert_eq!(strategy_error.code, "validation_failed");
        assert!(strategy_error.message.contains("query.minimizedStrategy"));
        assert_eq!(strategy_error.payload["captureAttempted"], json!(false));
        assert_eq!(strategy_error.payload["captureProduced"], json!(false));
        assert!(!strategy_error.payload.contains_key("templatePngStage"));
        assert!(!strategy_error.payload.contains_key("templatePngDecodeCompleted"));

        for original in [native_error, strategy_error] {
            let expected = original.clone();
            let err = complete_image_find_in_window(
                Err(original),
                SessionObservation {
                    foreground_preserved: Some(true),
                    cursor_preserved: Some(true),
                },
            ).unwrap_err();
            assert_eq!(err.code, expected.code);
            assert_eq!(err.message, expected.message);
            for (key, value) in expected.payload {
                assert_eq!(err.payload.get(&key), Some(&value), "{key}");
            }
            assert_eq!(err.payload["observationCompleted"], json!(false));
            assert_eq!(err.payload["observationStatus"], json!("unavailable"));
            assert_eq!(err.payload["dispatched"], json!(false));
            assert_eq!(err.payload["verified"], json!(false));
            assert_eq!(err.payload["visualChangeObserved"], Value::Null);
            assert!(err.payload.contains_key("visualChangeObserved"));
            assert!(!err.payload.contains_key("target"));
        }
    }

    fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, width, height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().expect("png header");
            writer.write_image_data(rgba).expect("png data");
        }
        out
    }

    fn encode_eight_bit_png(
        color: png::ColorType,
        width: u32,
        height: u32,
        pixels: &[u8],
    ) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, width, height);
            encoder.set_color(color);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(pixels).unwrap();
            writer.finish().unwrap();
        }
        bytes
    }

    fn make_solid(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        let mut buf = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..(width * height) {
            buf.extend_from_slice(&rgba);
        }
        buf
    }

    fn blit(
        dst: &mut [u8],
        dst_w: u32,
        x: u32,
        y: u32,
        src: &[u8],
        src_w: u32,
        src_h: u32,
    ) {
        for sy in 0..src_h {
            for sx in 0..src_w {
                let s_off = ((sy * src_w + sx) * 4) as usize;
                let d_off = (((y + sy) * dst_w + (x + sx)) * 4) as usize;
                dst[d_off..d_off + 4].copy_from_slice(&src[s_off..s_off + 4]);
            }
        }
    }

    #[test]
    fn decode_png_bytes_roundtrips_rgba() {
        let mut pixels = make_solid(4, 3, [10, 20, 30, 255]);
        pixels[0..4].copy_from_slice(&[200, 100, 50, 128]);
        let png_bytes = encode_rgba_png(4, 3, &pixels);
        let decoded = decode_png_bytes(&png_bytes).expect("decode png");
        assert_eq!(decoded.width, 4);
        assert_eq!(decoded.height, 3);
        assert_eq!(decoded.rgba, pixels);
    }

    #[test]
    fn decode_png_bytes_requires_complete_png_stream_after_the_first_frame() {
        let png_bytes = encode_rgba_png(2, 1, &[255, 0, 0, 255, 0, 255, 0, 255]);
        assert_eq!(&png_bytes[png_bytes.len() - 8..png_bytes.len() - 4], b"IEND");
        for removed in [1, 4, 12] {
            let incomplete = &png_bytes[..png_bytes.len() - removed];
            let error = decode_png_bytes(incomplete).unwrap_err();
            assert_eq!(error.code, "validation_failed");
        }
    }

    #[test]
    fn png_plane_budget_covers_grayscale_and_rgb_expansion() {
        for (color, pixels, byte_budget, frame_decoded) in [
            (png::ColorType::Grayscale, vec![10, 20, 30], 8, true),
            (png::ColorType::GrayscaleAlpha, vec![10, 255, 20, 128, 30, 64], 8, true),
            (png::ColorType::Rgb, vec![10, 20, 30, 40, 50, 60, 70, 80, 90], 10, true),
            (png::ColorType::Rgba, vec![10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255], 11, false),
        ] {
            let bytes = encode_eight_bit_png(color, 3, 1, &pixels);
            let error = decode_png_bytes_with_budget(&bytes, byte_budget).unwrap_err();
            assert_eq!(error.code, "budget_exceeded");
            assert_eq!(error.payload["pngDecodedBufferByteCount"], json!(pixels.len()));
            assert_eq!(error.payload["pngRgbaByteBudget"], json!(byte_budget));
            assert_eq!(error.payload["pngFrameDecoded"], json!(frame_decoded));
            assert_eq!(error.payload["pngStreamEndValidated"], json!(frame_decoded));
            assert_eq!(error.payload["pngRgbaNormalizationCompleted"], json!(false));
            assert_eq!(error.payload["pngOverBudgetPlaneAllocationAttempted"], json!(false));
            if frame_decoded {
                assert_eq!(error.payload["pngRgbaByteCount"], json!(12));
                assert_eq!(error.payload["pngDecodeStage"], json!("rgba_normalization_budget"));
                assert_eq!(error.payload["pngDimensionsScope"], json!("first_frame"));
            } else {
                assert_eq!(error.payload["pngRgbaByteCount"], Value::Null);
                assert_eq!(error.payload["pngDecodeStage"], json!("decoded_buffer_budget"));
                assert_eq!(error.payload["pngDimensionsScope"], json!("canvas"));
            }
        }
    }

    #[test]
    fn png_plane_budget_accepts_exact_rgba_boundary_with_correct_color_conversion() {
        for (color, pixels, expected_rgba) in [
            (
                png::ColorType::Grayscale,
                vec![10, 20, 30],
                vec![10, 10, 10, 255, 20, 20, 20, 255, 30, 30, 30, 255],
            ),
            (
                png::ColorType::GrayscaleAlpha,
                vec![10, 255, 20, 128, 30, 64],
                vec![10, 10, 10, 255, 20, 20, 20, 128, 30, 30, 30, 64],
            ),
            (
                png::ColorType::Rgb,
                vec![10, 20, 30, 40, 50, 60, 70, 80, 90],
                vec![10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255],
            ),
            (
                png::ColorType::Rgba,
                vec![10, 20, 30, 255, 40, 50, 60, 128, 70, 80, 90, 64],
                vec![10, 20, 30, 255, 40, 50, 60, 128, 70, 80, 90, 64],
            ),
        ] {
            let bytes = encode_eight_bit_png(color, 3, 1, &pixels);
            let frame = decode_png_bytes_with_budget(&bytes, 12).unwrap();
            assert_eq!(frame.width, 3);
            assert_eq!(frame.height, 1);
            assert_eq!(frame.rgba, expected_rgba, "{color:?}");
        }
    }

    #[test]
    fn png_plane_budget_validates_stream_end_before_rgba_expansion() {
        let bytes = encode_eight_bit_png(png::ColorType::Grayscale, 3, 1, &[10, 20, 30]);
        let error = decode_png_bytes_with_budget(&bytes[..bytes.len() - 1], 8).unwrap_err();
        assert_eq!(error.code, "validation_failed");
        assert!(error.message.contains("Failed to finish PNG template stream"));
    }

    #[test]
    fn png_plane_budget_keeps_first_animation_frame_dimensions_and_pixels() {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 3, 1);
            encoder.set_color(png::ColorType::Grayscale);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_animated(2, 0).unwrap();
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[10, 20, 30]).unwrap();
            writer.set_frame_dimension(1, 1).unwrap();
            writer.set_frame_position(2, 0).unwrap();
            writer.write_image_data(&[90]).unwrap();
            writer.finish().unwrap();
        }
        let error = decode_png_bytes_with_budget(&bytes, 9).unwrap_err();
        assert_eq!(error.code, "budget_exceeded");
        assert_eq!(error.payload["pngDecodeStage"], json!("rgba_normalization_budget"));
        assert_eq!(error.payload["pngDimensions"], json!({ "width": 3, "height": 1 }));
        assert_eq!(error.payload["pngDimensionsScope"], json!("first_frame"));
        assert_eq!(error.payload["pngDecodedBufferByteCount"], json!(3));
        assert_eq!(error.payload["pngRgbaByteCount"], json!(12));
        assert_eq!(error.payload["pngStreamEndValidated"], json!(true));
        let frame = decode_png_bytes_with_budget(&bytes, 12).unwrap();
        assert_eq!(frame.width, 3);
        assert_eq!(frame.height, 1);
        assert_eq!(frame.rgba, [10, 10, 10, 255, 20, 20, 20, 255, 30, 30, 30, 255]);
    }

    #[test]
    fn template_file_read_bounds_growth_after_metadata_preflight() {
        use std::fs::OpenOptions;
        use std::io::Write;

        let png = encode_rgba_png(2, 1, &[10, 20, 30, 255, 40, 50, 60, 255]);
        let path = std::env::temp_dir()
            .join(format!("wcm-template-growth-{}.png", crate::result::trace_id()));
        std::fs::write(&path, &png).unwrap();
        let reader = File::open(&path).unwrap();
        assert_eq!(reader.metadata().unwrap().len(), png.len() as u64);
        {
            let mut appended = OpenOptions::new().append(true).open(&path).unwrap();
            appended.write_all(b"more").unwrap();
        }
        let result = read_template_png(reader, png.len());
        std::fs::remove_file(&path).unwrap();
        let error = result.unwrap_err();
        assert_eq!(error.code, "budget_exceeded");
        assert_eq!(error.payload["templatePngByteBudget"], json!(png.len()));
        assert_eq!(error.payload["templatePngBytesRead"], json!(png.len() + 1));
        assert_eq!(error.payload["templatePngReadCompleted"], json!(false));
        assert_eq!(error.payload["templatePngValidationAttempted"], json!(false));
        assert_eq!(error.payload["captureAttempted"], json!(false));
        assert_eq!(error.payload["templatePngSource"], json!("file"));
        assert_eq!(error.payload["templatePngStage"], json!("file_read"));
        assert_eq!(error.payload["degradedReason"], json!("template_png_byte_budget_exceeded"));
        assert!(!error.payload.contains_key("templatePngFileBytesReported"));
        assert!(!path.exists());
    }

    #[test]
    fn template_file_read_accepts_exact_boundary_and_keeps_partial_io_failure() {
        struct FailsAfterPrefix(Cursor<&'static [u8]>);
        impl Read for FailsAfterPrefix {
            fn read(&mut self, output: &mut [u8]) -> std::io::Result<usize> {
                if self.0.position() == 3 {
                    return Err(std::io::Error::other("synthetic template read failure"));
                }
                self.0.read(output)
            }
        }
        assert_eq!(read_template_png(Cursor::new(b"abc"), 3).unwrap(), b"abc");
        assert!(read_template_png(Cursor::new(b""), 0).unwrap().is_empty());
        let error = read_template_png(FailsAfterPrefix(Cursor::new(b"abc")), 8).unwrap_err();
        assert_eq!(error.code, "validation_failed");
        assert!(error.message.contains("synthetic template read failure"));
        assert_eq!(error.payload["templatePngStage"], json!("file_read"));
        assert_eq!(error.payload["templatePngBytesRead"], json!(3));
        assert_eq!(error.payload["templatePngReadCompleted"], json!(false));
        assert_eq!(error.payload["templatePngValidationAttempted"], json!(false));
        assert_eq!(error.payload["captureAttempted"], json!(false));
    }

    #[test]
    fn template_base64_keeps_exact_padding_boundary_and_bounded_decode_failures() {
        for byte_budget in 0..=8 {
            let bytes = vec![42; byte_budget];
            let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
            assert_eq!(decode_template_png_base64(&encoded, byte_budget).unwrap(), bytes);
        }
        for (bytes, byte_budget, stage, decoded_count, buffer_size, complete) in [
            (b"ab".as_slice(), 1, "base64_decode", Some(2), 2, true),
            (b"abc".as_slice(), 1, "base64_decode", None, 2, false),
            (b"abcd".as_slice(), 1, "base64_size_check", None, 0, false),
            (b"abc".as_slice(), 2, "base64_decode", Some(3), 3, true),
            (b"abcd".as_slice(), 3, "base64_size_check", None, 0, false),
        ] {
            let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
            let error = decode_template_png_base64(&encoded, byte_budget).unwrap_err();
            assert_eq!(error.code, "budget_exceeded");
            assert_eq!(error.payload["templatePngSource"], json!("base64"));
            assert_eq!(error.payload["templatePngStage"], json!(stage));
            assert_eq!(error.payload["templatePngByteBudget"], json!(byte_budget));
            assert_eq!(error.payload["templatePngEncodedByteCount"], json!(encoded.len()));
            assert_eq!(error.payload["templatePngDecodeBufferByteCount"], json!(buffer_size));
            assert_eq!(error.payload["templatePngBytesDecoded"], json!(decoded_count));
            assert_eq!(error.payload["templatePngDecodeCompleted"], json!(complete));
            assert_eq!(error.payload["templatePngValidationAttempted"], json!(false));
            assert_eq!(error.payload["captureAttempted"], json!(false));
            assert_eq!(error.payload["verified"], json!(false));
            assert!(!error.payload.contains_key("templatePngBytesRead"));
        }
        for (encoded, byte_budget) in [("!!!!", 3), ("YQ", 1), ("Zh==", 1)] {
            let error = decode_template_png_base64(encoded, byte_budget).unwrap_err();
            assert_eq!(error.code, "validation_failed");
            assert_eq!(error.payload["templatePngStage"], json!("base64_decode"));
            assert_eq!(error.payload["templatePngDecodeCompleted"], json!(false));
            assert_eq!(error.payload["templatePngValidationAttempted"], json!(false));
            assert_eq!(error.payload["captureAttempted"], json!(false));
        }
    }

    #[test]
    fn template_query_keeps_source_preparation_and_png_validation_stages() {
        let pixels = [10, 20, 30, 255, 40, 50, 60, 255];
        let png = encode_rgba_png(2, 1, &pixels);
        let path = std::env::temp_dir()
            .join(format!("wcm-template-query-{}.png", crate::result::trace_id()));
        std::fs::write(&path, &png).unwrap();
        let file_query = json!({"templatePath": format!("  {}  ", path.display())})
            .as_object().cloned().unwrap();
        let b64_query = json!({
            "templateBase64": format!("  data:image/png;base64,{}  ",
                base64::engine::general_purpose::STANDARD.encode(&png)),
        }).as_object().cloned().unwrap();
        let valid_file = decode_template_from_query_with_png_budget(&file_query, png.len());
        let valid_base64 = decode_template_from_query_with_png_budget(&b64_query, png.len());
        let metadata_failure = decode_template_from_query_with_png_budget(&file_query, png.len() - 1);
        let conflicting_query = json!({"templateBase64": "!", "templatePath": path.display().to_string()})
            .as_object().cloned().unwrap();
        let base64_failure = decode_template_from_query_with_png_budget(&conflicting_query, png.len());
        let invalid = b"not PNG";
        std::fs::write(&path, invalid).unwrap();
        let invalid_file = decode_template_from_query_with_png_budget(&file_query, 8);
        let invalid_base64_query = json!({
            "templateBase64": base64::engine::general_purpose::STANDARD.encode(invalid),
        }).as_object().cloned().unwrap();
        let invalid_base64 = decode_template_from_query_with_png_budget(&invalid_base64_query, 8);
        std::fs::remove_file(&path).unwrap();

        for result in [valid_file, valid_base64] {
            let frame = result.unwrap();
            assert_eq!((frame.width, frame.height), (2, 1));
            assert_eq!(frame.rgba, pixels);
        }
        let error = metadata_failure.unwrap_err();
        assert_eq!(error.code, "budget_exceeded");
        assert_eq!(error.payload["templatePngStage"], json!("file_metadata"));
        assert_eq!(error.payload["templatePngFileBytesReported"], json!(png.len()));
        assert_eq!(error.payload["templatePngReadAttempted"], json!(false));
        assert_eq!(error.payload["templatePngBytesRead"], json!(0));
        assert_eq!(error.payload["templatePngValidationAttempted"], json!(false));
        let error = base64_failure.unwrap_err();
        assert_eq!(error.code, "validation_failed");
        assert_eq!(error.payload["templatePngSource"], json!("base64"));
        assert_eq!(error.payload["templatePngStage"], json!("base64_decode"));
        assert!(!error.payload.contains_key("templatePngReadAttempted"));

        for (result, source, count_field, completed_field) in [
            (invalid_file, "file", "templatePngBytesRead", "templatePngReadCompleted"),
            (invalid_base64, "base64", "templatePngBytesDecoded", "templatePngDecodeCompleted"),
        ] {
            let error = result.unwrap_err();
            assert_eq!(error.code, "validation_failed");
            assert_eq!(error.payload["templatePngSource"], json!(source));
            assert_eq!(error.payload["templatePngStage"], json!("png_validation"));
            assert_eq!(error.payload["templatePngValidationAttempted"], json!(true));
            assert_eq!(error.payload["degradedReason"], json!("template_png_validation_failed"));
            assert_eq!(error.payload[count_field], json!(invalid.len()));
            assert_eq!(error.payload[completed_field], json!(true));
            assert_eq!(error.payload["captureAttempted"], json!(false));
            assert_eq!(error.payload["verified"], json!(false));
        }
        let missing = decode_template_from_query_with_png_budget(&file_query, 8).unwrap_err();
        assert_eq!(missing.code, "validation_failed");
        assert_eq!(missing.payload["templatePngStage"], json!("file_open"));
        assert_eq!(missing.payload["templatePngReadAttempted"], json!(false));
        assert_eq!(missing.payload["templatePngValidationAttempted"], json!(false));
        assert!(!path.exists());

        // Non-string templateBase64 must fail immediately at $.query.templateBase64 and must NOT fall through to templatePath.
        let guard_path = std::env::temp_dir()
            .join(format!("wcm-template-nofallthrough-{}.png", crate::result::trace_id()));
        std::fs::write(&guard_path, &png).unwrap();
        for bad_base64 in [json!(123), Value::Null, json!(true), json!([])] {
            let non_string_conflict = json!({
                "templateBase64": bad_base64,
                "templatePath": guard_path.display().to_string(),
            })
            .as_object()
            .cloned()
            .unwrap();
            let err = decode_template_from_query_with_png_budget(&non_string_conflict, png.len()).unwrap_err();
            assert_eq!(err.code, "validation_failed");
            assert_eq!(err.payload["inputPath"], json!("$.query.templateBase64"));
            assert_eq!(err.payload["templatePngReadAttempted"], json!(false));
            assert_eq!(err.payload["captureAttempted"], json!(false));
        }
        std::fs::remove_file(&guard_path).unwrap();

        for bad_path in [json!(123), Value::Null, json!("   ")] {
            let bad_path_query = json!({ "templatePath": bad_path }).as_object().cloned().unwrap();
            let err = decode_template_from_query_with_png_budget(&bad_path_query, png.len()).unwrap_err();
            assert_eq!(err.code, "validation_failed");
            assert_eq!(err.payload["inputPath"], json!("$.query.templatePath"));
            assert_eq!(err.payload["templatePngReadAttempted"], json!(false));
            assert_eq!(err.payload["captureAttempted"], json!(false));
        }
    }

    fn assert_empty_template_mask(payload: &JsonObject) {
        assert_eq!(payload["route"], json!("image-template"));
        assert_eq!(payload["degradedReason"], json!("template_mask_empty"));
        assert_eq!(payload["templatePngStage"], json!("mask_validation"));
        assert_eq!(payload["templatePngValidationAttempted"], json!(true));
        assert_eq!(payload["templateMaskAlphaThreshold"], json!(128));
        assert_eq!(payload["templateMaskIncludedPixelCount"], json!(0));
        assert_eq!(payload["templateMaskValidationAttempted"], json!(true));
        assert_eq!(payload["templateMaskValidated"], json!(false));
        assert_eq!(payload["observationStatus"], json!("unavailable"));
        for key in [
            "captureAttempted", "captureReliable", "minimizedWakeAttempted",
            "minimizedWakeApplied", "dispatched", "observationCompleted",
            "intrusiveFallbackRequired", "verified",
        ] {
            assert_eq!(payload[key], json!(false), "{key}");
        }
    }

    #[test]
    fn template_mask_validation_rejects_empty_rgba_for_both_sources() {
        for alpha in [0, 127] {
            let png = encode_rgba_png(2, 1, &[10, 20, 30, alpha, 40, 50, 60, alpha]);
            let path = std::env::temp_dir()
                .join(format!("wcm-template-mask-{}.png", crate::result::trace_id()));
            std::fs::write(&path, &png).unwrap();
            let file_query = json!({"templatePath": path.display().to_string()})
                .as_object().cloned().unwrap();
            let base64_query = json!({
                "templateBase64": base64::engine::general_purpose::STANDARD.encode(&png),
            }).as_object().cloned().unwrap();
            let file_result = decode_template_from_query(&file_query);
            let base64_result = decode_template_from_query(&base64_query);
            std::fs::remove_file(&path).unwrap();

            for (result, source, count_field, completed_field) in [
                (file_result, "file", "templatePngBytesRead", "templatePngReadCompleted"),
                (base64_result, "base64", "templatePngBytesDecoded", "templatePngDecodeCompleted"),
            ] {
                let error = result.expect_err("a template without included pixels is invalid");
                assert_eq!(error.code, "validation_failed");
                assert_empty_template_mask(&error.payload);
                assert_eq!(error.payload["templatePngSource"], json!(source));
                assert_eq!(error.payload[count_field], json!(png.len()));
                assert_eq!(error.payload[completed_field], json!(true));
            }
            assert!(!path.exists());
        }
    }

    #[test]
    fn template_mask_validation_preserves_generic_png_alpha_and_accepts_128() {
        for alpha in [0, 127] {
            let pixels = [10, 20, 30, alpha, 40, 50, 60, alpha];
            let decoded = decode_png_bytes(&encode_rgba_png(2, 1, &pixels)).unwrap();
            assert_eq!((decoded.width, decoded.height), (2, 1));
            assert_eq!(decoded.rgba, pixels);
        }

        let pixels = [10, 20, 30, 127, 40, 50, 60, 128];
        let query = json!({
            "templateBase64": base64::engine::general_purpose::STANDARD
                .encode(encode_rgba_png(2, 1, &pixels)),
        }).as_object().cloned().unwrap();
        let template = decode_template_from_query(&query).unwrap();
        assert_eq!(template.rgba, pixels);
        let frame = [255, 255, 255, 255, 40, 50, 60, 255];
        let matched = find_template_in_frame(
            &frame, 2, 1, &template.rgba, 2, 1, 1.0, None,
        ).unwrap().matched.expect("alpha 128 must include a pixel and alpha 127 must mask it");
        assert_eq!((matched.left, matched.top, matched.score), (0, 0, 1.0));
    }

    #[test]
    fn template_mask_validation_rejects_grayscale_alpha_after_expansion() {
        let png = encode_eight_bit_png(png::ColorType::GrayscaleAlpha, 2, 1, &[42, 0, 73, 127]);
        let decoded = decode_png_bytes(&png).unwrap();
        assert_eq!(decoded.rgba, [42, 42, 42, 0, 73, 73, 73, 127]);
        let query = json!({
            "templateBase64": base64::engine::general_purpose::STANDARD.encode(&png),
        }).as_object().cloned().unwrap();
        let error = decode_template_from_query(&query).unwrap_err();
        assert_eq!(error.code, "validation_failed");
        assert_empty_template_mask(&error.payload);
    }

    #[cfg(windows)]
    #[test]
    fn template_mask_validation_reaches_runtime_before_capture_and_presence_waits() {
        let runtime = crate::runtime::Runtime::new(crate::types::RuntimeEnv::new());
        let png = encode_rgba_png(2, 1, &[10, 20, 30, 0, 40, 50, 60, 127]);
        let query = json!({
            "windowHandleHash": "not-a-window", "minimizedStrategy": "background_wake",
            "templateBase64": base64::engine::general_purpose::STANDARD.encode(&png),
        });
        let resolve = runtime.run_tool("target.resolve", &json!({
            "kind": "image", "query": query, "evidenceLevel": "debug",
        }));
        let present = runtime.run_tool("observe.waitFor", &json!({
            "condition": "image_present", "query": query,
            "timeoutMs": 50, "intervalMs": 50, "evidenceLevel": "debug",
        }));
        let absent = runtime.run_tool("observe.waitFor", &json!({
            "condition": "image_absent", "query": query,
            "timeoutMs": 50, "intervalMs": 50, "evidenceLevel": "debug",
        }));
        for result in [&resolve, &present, &absent] {
            assert_eq!(result["ok"], json!(false));
            assert_eq!(result["error"]["code"], json!("validation_failed"));
            let evidence = &result["evidence"];
            assert_empty_template_mask(evidence.as_object().unwrap());
            assert_eq!(evidence["captureRoute"], json!("none"));
            for key in ["captureProduced", "captureFrameReadbackCompleted", "captureOutputDelivered"] {
                assert_eq!(evidence[key], json!(false), "{key}");
            }
            for key in ["foregroundPreserved", "cursorPreserved", "backgroundSafe"] {
                assert!(evidence.get(key).is_some(), "{key}");
            }
            assert!(!result.contains_key("data"));
        }
        for result in [&present, &absent] {
            assert_eq!(result["evidence"]["matched"], json!(false));
            assert_eq!(result["evidence"]["conditionVerified"], json!(false));
            assert_eq!(result["evidence"]["attempts"], json!(1));
        }
        assert!(resolve["error"]["nextAction"].as_str().unwrap().contains("templatePngStage"));
    }

    #[test]
    fn image_min_score_preserves_only_missing_default_and_valid_numbers() {
        assert_eq!(parse_min_score(&JsonObject::new()).unwrap(), 0.9);
        for (value, expected) in [
            (json!(0.1), 0.1), (json!(0.15), 0.15), (json!(0.9), 0.9),
            (json!(1), 1.0), (json!(1.0), 1.0),
        ] {
            let query = json!({"minScore": value}).as_object().cloned().unwrap();
            assert_eq!(parse_min_score(&query).unwrap(), expected);
        }
    }

    fn assert_image_min_score_rejection(payload: &JsonObject) {
        assert_eq!(payload["inputPath"], json!("$.query.minScore"));
        assert_eq!(payload["degradedReason"], json!("image_min_score_invalid"));
        assert_eq!(payload["minScoreValidationAttempted"], json!(true));
        assert_eq!(payload["minScoreValidated"], json!(false));
        assert_eq!(payload["route"], json!("none"));
        assert_eq!(payload["captureRoute"], json!("none"));
        assert_eq!(payload["observationStatus"], json!("unavailable"));
        for key in [
            "templatePngReadAttempted", "templatePngDecodeAttempted", "templatePngValidationAttempted",
            "captureAttempted", "captureProduced", "captureFrameReadbackCompleted",
            "captureOutputDelivered", "captureReliable", "minimizedWakeAttempted",
            "minimizedWakeApplied", "dispatched", "observationCompleted",
            "intrusiveFallbackRequired", "verified",
        ] {
            assert_eq!(payload[key], json!(false), "{key}");
        }
        assert!(!payload.contains_key("templatePngStage"));
    }

    #[cfg(windows)]
    #[test]
    fn image_min_score_rejects_invalid_input_before_template_decode() {
        for value in [
            Value::Null, json!(true), json!(false), json!("0.9"), json!([]), json!({}),
            json!(-1), json!(0), json!(0.099), json!(1.001), json!(u64::MAX),
        ] {
            let query = json!({
                "windowHandleHash": "not-a-window", "minimizedStrategy": "background_wake",
                "templateBase64": "!", "minScore": value,
            }).as_object().cloned().unwrap();
            let error = image_find_in_window_dispatch(&mut ImageQuery::new(&query), VisualCapture::Single).unwrap_err();
            println!("image-min-score-validation={}", json!({
                "value": value, "code": error.code,
                "inputPath": error.payload.get("inputPath"),
                "degradedReason": error.payload.get("degradedReason"),
                "templatePngStage": error.payload.get("templatePngStage"),
                "captureAttempted": error.payload.get("captureAttempted"),
            }));
            assert_eq!(error.code, "validation_failed");
            assert_image_min_score_rejection(&error.payload);
        }
    }

    #[cfg(windows)]
    #[test]
    fn image_min_score_runtime_rejection_does_not_verify_presence_or_absence() {
        let runtime = crate::runtime::Runtime::new(crate::types::RuntimeEnv::new());
        let query = json!({
            "windowHandleHash": "not-a-window", "minimizedStrategy": "background_wake",
            "templateBase64": "!", "minScore": "0.9",
        });
        let resolve = runtime.run_tool("target.resolve", &json!({
            "kind": "image", "query": query, "evidenceLevel": "debug",
        }));
        let present = runtime.run_tool("observe.waitFor", &json!({
            "condition": "image_present", "query": query,
            "timeoutMs": 50, "intervalMs": 50, "evidenceLevel": "debug",
        }));
        let absent = runtime.run_tool("observe.waitFor", &json!({
            "condition": "image_absent", "query": query,
            "timeoutMs": 50, "intervalMs": 50, "evidenceLevel": "debug",
        }));
        for result in [&resolve, &present, &absent] {
            assert_eq!(result["ok"], json!(false));
            assert_eq!(result["error"]["code"], json!("validation_failed"));
            assert_image_min_score_rejection(result["evidence"].as_object().unwrap());
            for key in ["foregroundPreserved", "cursorPreserved", "backgroundSafe"] {
                assert!(result["evidence"].get(key).is_some(), "{key}");
            }
            assert!(!result.contains_key("data"));
        }
        for result in [&present, &absent] {
            assert_eq!(result["evidence"]["matched"], json!(false));
            assert_eq!(result["evidence"]["conditionVerified"], json!(false));
            assert_eq!(result["evidence"]["attempts"], json!(1));
        }
        let hint = resolve["error"]["nextAction"].as_str().unwrap();
        assert!(hint.contains("query.minScore"));
        assert!(!hint.contains("lower minScore"));
    }

    fn assert_image_region_rejection(error: &ProviderError, input_path: &str) {
        assert_eq!(error.code, "validation_failed");
        assert_eq!(error.payload["inputPath"], json!(input_path));
        assert_eq!(error.payload["degradedReason"], json!("image_region_invalid"));
        assert_eq!(error.payload["regionValidationAttempted"], json!(true));
        assert_eq!(error.payload["regionValidated"], json!(false));
        assert_eq!(error.payload["route"], json!("none"));
        assert_eq!(error.payload["captureRoute"], json!("none"));
        assert_eq!(error.payload["observationStatus"], json!("unavailable"));
        for key in [
            "captureAttempted", "captureProduced", "captureFrameReadbackCompleted",
            "captureOutputDelivered", "printWindowFallbackAttempted", "captureReliable",
            "templatePngReadAttempted", "templatePngDecodeAttempted", "templatePngValidationAttempted",
            "minimizedWakeAttempted", "minimizedWakeApplied", "dispatched", "verified",
            "observationCompleted", "intrusiveFallbackRequired",
        ] {
            assert_eq!(error.payload[key], json!(false), "{key}: {error:?}");
        }
        assert!(!error.payload.contains_key("templatePngStage"));
    }

    #[cfg(windows)]
    #[test]
    fn image_region_validation_rejects_malformed_input_before_template_decode() {
        let cases = [
            ("null", json!(null), "$.query.region"),
            ("array", json!([]), "$.query.region"),
            ("string", json!("region"), "$.query.region"),
            ("boolean", json!(true), "$.query.region"),
            ("empty", json!({}), "$.query.region.left"),
            ("negative-left", json!({"left": -1, "top": 0, "width": 2, "height": 2}), "$.query.region.left"),
            ("fractional-height", json!({"left": 0, "top": 0, "width": 2, "height": 1.5}), "$.query.region.height"),
            ("missing-height", json!({"left": 0, "top": 0, "width": 2}), "$.query.region.height"),
            ("string-width", json!({"left": 0, "top": 0, "width": "2", "height": 2}), "$.query.region.width"),
        ];
        for (case, region, input_path) in &cases {
            let query = json!({
                "windowHandleHash": "not-a-window",
                "minimizedStrategy": "background_wake",
                "templateBase64": "!",
                "region": region,
            }).as_object().unwrap().clone();
            let error = image_find_in_window_dispatch(&mut ImageQuery::new(&query), VisualCapture::Single).unwrap_err();
            println!("image-region-validation-probe={}", json!({
                "case": case,
                "regionRejected": error.payload.get("degradedReason") == Some(&json!("image_region_invalid")),
                "code": error.code, "message": error.message,
                "inputPath": error.payload.get("inputPath"),
                "templatePngStage": error.payload.get("templatePngStage"),
                "captureAttempted": error.payload.get("captureAttempted"),
                "minimizedWakeAttempted": error.payload.get("minimizedWakeAttempted"),
            }));
            assert_image_region_rejection(&error, input_path);
        }
    }

    #[test]
    fn image_region_validation_rejects_wrapped_coordinates_instead_of_matching() {
        for field in ["left", "top", "width", "height"] {
            for number in [u64::from(u32::MAX) + 1, u64::MAX] {
                let mut region = json!({"left": 0, "top": 0, "width": 2, "height": 2});
                region[field] = json!(number);
                let query = json!({"region": region}).as_object().unwrap().clone();
                let error = parse_region(&query).unwrap_err();
                println!("image-region-wrapped-probe={}", json!({
                    "field": field, "requested": number, "code": error.code,
                    "inputPath": error.payload.get("inputPath"),
                    "captureAttempted": error.payload.get("captureAttempted"),
                }));
                assert_image_region_rejection(&error, &format!("$.query.region.{field}"));
            }
        }
    }

    #[test]
    fn image_region_validation_rejects_zero_extent_instead_of_full_frame_matching() {
        for field in ["width", "height"] {
            let mut region = json!({"left": 0, "top": 0, "width": 2, "height": 2});
            region[field] = json!(0);
            let query = json!({"region": region}).as_object().unwrap().clone();
            let error = parse_region(&query).unwrap_err();
            println!("image-region-zero-probe={}", json!({
                "field": field, "code": error.code, "inputPath": error.payload.get("inputPath"),
                "captureAttempted": error.payload.get("captureAttempted"),
            }));
            assert_image_region_rejection(&error, &format!("$.query.region.{field}"));
        }
    }

    #[test]
    fn image_region_validation_keeps_omitted_and_valid_region_search() {
        assert_eq!(parse_region(&JsonObject::new()).unwrap(), None);
        let query = json!({"region": {"left": 2, "top": 1, "width": 6, "height": 6}})
            .as_object().unwrap().clone();
        let region = parse_region(&query).unwrap();
        assert_eq!(region, Some((2, 1, 6, 6)));
        let mut frame = make_solid(8, 8, [0, 0, 0, 255]);
        let template = make_solid(2, 2, [220, 30, 40, 255]);
        blit(&mut frame, 8, 4, 3, &template, 2, 2);
        let matched = find_template_in_frame(&frame, 8, 8, &template, 2, 2, 1.0, region)
            .unwrap().matched.unwrap();
        assert_eq!((matched.left, matched.top, matched.score), (4, 3, 1.0));
        assert!(find_template_in_frame(&frame, 8, 8, &template, 2, 2, 1.0, Some((0, 0, 2, 2)))
            .unwrap().matched.is_none());
    }

    #[test]
    fn image_region_validation_keeps_u32_boundary_and_frame_intersection() {
        let mut frame = make_solid(8, 8, [0, 0, 0, 255]);
        let template = make_solid(2, 2, [220, 30, 40, 255]);
        blit(&mut frame, 8, 4, 3, &template, 2, 2);
        let query = json!({"region": {"left": 4, "top": 3, "width": u32::MAX, "height": u32::MAX}})
            .as_object().unwrap().clone();
        let region = parse_region(&query).unwrap();
        assert_eq!(region, Some((4, 3, u32::MAX, u32::MAX)));
        let matched = find_template_in_frame(&frame, 8, 8, &template, 2, 2, 1.0, region)
            .unwrap().matched.unwrap();
        assert_eq!((matched.left, matched.top, matched.score), (4, 3, 1.0));
        let query = json!({"region": {"left": u32::MAX, "top": u32::MAX, "width": 1, "height": 1}})
            .as_object().unwrap().clone();
        let region = parse_region(&query).unwrap();
        assert_eq!(region, Some((u32::MAX, u32::MAX, 1, 1)));
        assert!(find_template_in_frame(&frame, 8, 8, &template, 2, 2, 1.0, region)
            .unwrap().matched.is_none());
    }

    #[cfg(windows)]
    #[test]
    fn single_visual_queries_require_a_bound_target_before_recognition() {
        let template = base64::engine::general_purpose::STANDARD.encode(encode_rgba_png(2, 2, &[255; 16]));
        let query = json!({
            "windowHandleHash": "not-a-window", "text": "expected", "templateBase64": template,
            "minimizedStrategy": "background_wake",
        });
        let query = query.as_object().unwrap();
        let ocr = crate::providers::ocr::ocr_find_in_window(query).unwrap_err();
        assert_eq!(ocr.payload["ocrRecognitionAttempted"], false);
        for error in [ocr, image_find_in_window(query).unwrap_err()] {
            assert_eq!(error.code, "target_not_found");
            assert_eq!(error.payload["visualTargetIdentityPhase"], "before_baseline");
            assert_eq!(error.payload["degradedReason"], "visual_target_identity_unavailable");
            for key in ["captureAttempted", "minimizedWakeAttempted", "observationCompleted", "backgroundSafe"] {
                assert_eq!(error.payload[key], false, "{key}");
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn visual_wait_identity_loss_cannot_establish_presence_or_absence() {
        let runtime = crate::runtime::Runtime::new(crate::types::RuntimeEnv::new());
        let template = base64::engine::general_purpose::STANDARD.encode(encode_rgba_png(2, 2, &[255; 16]));
        for condition in ["text_present", "text_absent", "image_present", "image_absent"] {
            let result = runtime.run_tool("observe.waitFor", &json!({
                "condition": condition, "timeoutMs": 50, "intervalMs": 50,
                "query": { "windowHandleHash": "not-a-window", "text": "expected", "templateBase64": template },
            }));
            assert_eq!(result["error"]["code"], "target_not_found", "{result:?}");
            let evidence = &result["evidence"];
            for view in [evidence, &evidence["firstVisualObservation"], &evidence["latestVisualObservation"]] {
                assert_eq!(view["visualTargetIdentityPhase"], "before_baseline");
                assert_eq!(view["observationStatus"], "unavailable");
                assert_eq!(view["captureAttempted"], false);
                assert_eq!(view["minimizedWakeAttempted"], false);
                assert_eq!(view["observationCompleted"], false);
            }
            for key in ["matched", "conditionVerified", "dispatched", "verified"] {
                assert_eq!(evidence[key], false, "{condition}/{key}");
            }
            assert_eq!(evidence["attempts"], 1);
        }
    }

    #[cfg(windows)]
    #[test]
    fn image_region_validation_preserves_required_target_strategy_and_template_order() {
        let mut query = json!({
            "windowHandleHash": "", "minimizedStrategy": "restore",
            "region": null, "templateBase64": "!",
        }).as_object().unwrap().clone();
        let error = image_find_in_window_dispatch(&mut ImageQuery::new(&query), VisualCapture::Single).unwrap_err();
        assert!(error.message.contains("query.windowHandleHash"));
        assert_eq!(error.payload["captureAttempted"], json!(false));
        assert!(!error.payload.contains_key("regionValidationAttempted"));
        query.insert("windowHandleHash".to_string(), json!("not-a-window"));
        let error = image_find_in_window_dispatch(&mut ImageQuery::new(&query), VisualCapture::Single).unwrap_err();
        assert_eq!(error.payload["degradedReason"], json!("minimized_strategy_invalid"));
        assert_eq!(error.payload["captureAttempted"], json!(false));
        assert!(!error.payload.contains_key("regionValidationAttempted"));
        query.insert("minimizedStrategy".to_string(), json!("report_only"));
        query.insert("region".to_string(), json!({"left": 0, "top": 0, "width": 2, "height": 2}));
        let error = image_find_in_window_dispatch(&mut ImageQuery::new(&query), VisualCapture::Single).unwrap_err();
        assert_eq!(error.payload["templatePngStage"], json!("base64_decode"));
        assert_eq!(error.payload["captureAttempted"], json!(false));
        assert!(!error.payload.contains_key("regionValidationAttempted"));
    }

    #[test]
    fn template_matching_finishes_on_a_full_grid_match_before_budget_exhaustion() {
        let mut frame = make_solid(1280, 720, [128, 128, 128, 255]);
        let template = make_solid(16, 16, [127, 127, 127, 255]);
        blit(&mut frame, 1280, 4, 0, &template, 16, 16);

        let search = find_template_in_frame(&frame, 1280, 720, &template, 16, 16, 0.9, None)
            .expect("a fully scored perfect match must not require the rest of the grid");
        let matched = search.matched.unwrap();
        assert_eq!((matched.left, matched.top, matched.score), (4, 0, 1.0));
        assert_eq!(search.sample_comparisons, 3 * 16 * 16);
    }

    #[test]
    fn template_matching_grid_requires_every_unmasked_pixel_for_early_completion() {
        let frame = make_solid(24, 24, [127, 127, 127, 255]);
        let mut template = make_solid(24, 24, [0, 0, 0, 127]);
        template[..4].copy_from_slice(&[127, 127, 127, 128]);
        let search = find_template_in_frame_with_budget(
            &frame, 24, 24, &template, 24, 24, 1.0, None, 1,
        ).unwrap();
        assert_eq!(search.matched.unwrap().score, 1.0);
        assert_eq!(search.sample_comparisons, 1);

        template[7] = 128;
        let error = find_template_in_frame_with_budget(
            &frame, 24, 24, &template, 24, 24, 1.0, None, 1,
        ).unwrap_err();
        assert_eq!(error.best_candidate_score, None);
        let search = find_template_in_frame(&frame, 24, 24, &template, 24, 24, 1.0, None)
            .unwrap();
        assert_eq!(search.matched, None);
    }

    #[test]
    fn template_matching_uniform_near_match_work_witness() {
        let frame = make_solid(512, 256, [128, 128, 128, 255]);
        let template = make_solid(24, 24, [127, 127, 127, 255]);
        let exact_origins = u64::from(512u32 - 24 + 1) * u64::from(256u32 - 24 + 1);
        let minimum_exact_samples = exact_origins * 24 * 24;
        let started = Instant::now();
        let error = find_template_in_frame(&frame, 512, 256, &template, 24, 24, 0.9, None)
            .expect_err("a partial near-match cannot bypass the comparison budget");
        println!("image-template-work-witness={}", json!({
            "frameDimensions": [512, 256], "templateDimensions": [24, 24],
            "minimumExactSampleComparisonsForUniformInput": minimum_exact_samples,
            "comparisonCountMeasured": true, "sampleComparisons": error.sample_comparisons,
            "sampleComparisonBudget": error.sample_comparison_budget,
            "elapsedMs": started.elapsed().as_millis(),
            "phase": error.phase.as_str(), "bestCandidateScore": error.best_candidate_score,
            "observationCompleted": false, "returnedTarget": false,
            "realApplicationAcceptancePerformed": false,
        }));
        assert!(minimum_exact_samples > MAX_TEMPLATE_SAMPLE_COMPARISONS);
        assert_eq!(error.sample_comparisons, MAX_TEMPLATE_SAMPLE_COMPARISONS);
        assert_eq!(error.sample_comparison_budget, MAX_TEMPLATE_SAMPLE_COMPARISONS);
        assert_eq!(error.phase, TemplateSearchPhase::Exact);
        assert!((error.best_candidate_score.unwrap() - (1.0 - 1.0 / 255.0)).abs() < 1e-12);
    }

    #[test]
    fn template_matching_budget_direct_boundary_keeps_partial_candidates_incomplete() {
        let frame = make_solid(2, 1, [128, 128, 128, 255]);
        let template = make_solid(1, 1, [127, 127, 127, 255]);
        for budget in [0, 1] {
            let error = find_template_in_frame_with_budget(
                &frame, 2, 1, &template, 1, 1, 0.9, None, budget,
            ).unwrap_err();
            assert_eq!(error.sample_comparisons, budget);
            assert_eq!(error.phase, TemplateSearchPhase::Direct);
            assert_eq!(error.best_candidate_score.is_some(), budget != 0);
        }
        let search = find_template_in_frame_with_budget(
            &frame, 2, 1, &template, 1, 1, 0.9, None, 2,
        ).unwrap();
        let matched = search.matched.unwrap();
        assert_eq!((matched.left, matched.top), (1, 0));
        assert!((matched.score - (1.0 - 1.0 / 255.0)).abs() < 1e-12);
        assert_eq!(search.sample_comparisons, 2);
        assert_eq!(search.evidence()["completed"], json!(true));
        assert_eq!(search.evidence()["budgetExceeded"], json!(false));
    }

    #[test]
    fn template_matching_counts_overlapping_refinement_origins_once() {
        let frame = [250, 250, 250, 255].repeat(14 * 12);
        let template = [255u8; 12 * 12 * 4];
        // Two coarse origins, three distinct refinement origins and three exact checks.
        let budget = (2 + 3 + 3) * 12 * 12;
        let search = find_template_in_frame_with_budget(
            &frame, 14, 12, &template, 12, 12, 0.9, None, budget,
        ).unwrap();
        assert_eq!(search.sample_comparisons, budget);
        assert_eq!(search.matched.unwrap().left, 2);
        let error = find_template_in_frame_with_budget(
            &frame, 14, 12, &template, 12, 12, 0.9, None, budget - 1,
        ).unwrap_err();
        assert_eq!(error.phase, TemplateSearchPhase::Exact);
        assert_eq!(error.sample_comparisons, budget - 1);
    }

    #[test]
    fn template_matching_budget_is_shared_across_coarse_refinement_and_exact_search() {
        let frame = make_solid(24, 24, [128, 128, 128, 255]);
        let template = make_solid(24, 24, [127, 127, 127, 255]);
        for (budget, phase, has_exact_candidate) in [
            (143, TemplateSearchPhase::Coarse, false),
            (144, TemplateSearchPhase::Refinement, false),
            (719, TemplateSearchPhase::Refinement, false),
            (720, TemplateSearchPhase::Exact, true),
            (1295, TemplateSearchPhase::Exact, true),
        ] {
            let error = find_template_in_frame_with_budget(
                &frame, 24, 24, &template, 24, 24, 0.9, None, budget,
            ).unwrap_err();
            assert_eq!(error.sample_comparisons, budget);
            assert_eq!(error.phase, phase);
            assert_eq!(error.best_candidate_score.is_some(), has_exact_candidate);
        }
        let search = find_template_in_frame_with_budget(
            &frame, 24, 24, &template, 24, 24, 0.9, None, 1296,
        ).unwrap();
        assert_eq!(search.sample_comparisons, 1296);
        assert_eq!(search.phase, TemplateSearchPhase::Exact);
        assert!(search.matched.is_some());
    }

    #[test]
    fn template_matching_budget_requires_exact_perfect_score_before_early_completion() {
        let template = make_solid(24, 24, [127, 127, 127, 255]);
        let error = find_template_in_frame_with_budget(
            &template, 24, 24, &template, 24, 24, 1.0, None, 144,
        ).unwrap_err();
        assert_eq!(error.phase, TemplateSearchPhase::Refinement);
        assert_eq!(error.best_candidate_score, None);
        let search = find_template_in_frame_with_budget(
            &template, 24, 24, &template, 24, 24, 1.0, None, 720,
        ).unwrap();
        assert_eq!(search.matched.unwrap().score, 1.0);
        assert_eq!(search.sample_comparisons, 720);
        assert_eq!(search.phase, TemplateSearchPhase::Refinement);

        let frame = make_solid(3, 1, [127, 127, 127, 255]);
        let search = find_template_in_frame_with_budget(
            &frame, 3, 1, &template[..4], 1, 1, 1.0, None, 1,
        ).unwrap();
        assert_eq!(search.matched.unwrap().score, 1.0);
        assert_eq!(search.sample_comparisons, 1);
    }

    #[test]
    fn template_matching_budget_counts_error_pruning_and_completes_negative_searches() {
        let frame = make_solid(2, 1, [255, 255, 255, 255]);
        let template = make_solid(1, 1, [0, 0, 0, 255]);
        let error = find_template_in_frame_with_budget(
            &frame, 2, 1, &template, 1, 1, 1.0, None, 1,
        ).unwrap_err();
        assert_eq!(error.sample_comparisons, 1);
        assert_eq!(error.best_candidate_score, None);
        let search = find_template_in_frame_with_budget(
            &frame, 2, 1, &template, 1, 1, 1.0, None, 2,
        ).unwrap();
        assert_eq!(search.matched, None);
        assert_eq!(search.sample_comparisons, 2);
        assert_eq!(search.evidence()["bestCandidateScore"], Value::Null);
        assert_eq!(search.evidence()["completed"], json!(true));
    }

    #[test]
    fn template_matching_budget_preserves_mask_region_and_no_candidate_completion() {
        let frame = make_solid(2, 1, [127, 127, 127, 255]);
        let template = [255, 255, 255, 127, 127, 127, 127, 128];
        let search = find_template_in_frame_with_budget(
            &frame, 2, 1, &template, 2, 1, 1.0, None, 1,
        ).unwrap();
        assert_eq!(search.sample_comparisons, 1);
        assert_eq!(search.matched.unwrap().score, 1.0);

        let frame = make_solid(4, 3, [128, 128, 128, 255]);
        let template = make_solid(1, 1, [127, 127, 127, 255]);
        let search = find_template_in_frame_with_budget(
            &frame, 4, 3, &template, 1, 1, 0.9, Some((1, 1, 2, 1)), 2,
        ).unwrap();
        let matched = search.matched.unwrap();
        assert_eq!((matched.left, matched.top), (2, 1));
        assert_eq!(search.sample_comparisons, 2);
        let empty = find_template_in_frame_with_budget(
            &frame, 4, 3, &template, 1, 1, 0.9, Some((4, 3, 1, 1)), 0,
        ).unwrap();
        assert_eq!(empty.matched, None);
        assert_eq!(empty.sample_comparisons, 0);
        assert_eq!(empty.phase, TemplateSearchPhase::NotStarted);
    }

    #[test]
    fn template_matching_budget_failure_retains_capture_state_without_promoting_a_candidate() {
        let capture = json!({
            "captureRoute": "print-window", "captureProduced": true, "captureReliable": true,
            "degradedReason": "wgc_capture_failed", "wgcError": "original WGC error",
            "minimizedWakeAttempted": true, "minimizedWakeApplied": true,
            "windowMinimizedBefore": true, "windowMinimizedAfter": false, "windowStateChanged": true,
            "foregroundPreserved": null, "cursorPreserved": false, "backgroundSafe": false,
        }).as_object().unwrap().clone();
        let error = TemplateSearchBudgetExceeded {
            sample_comparisons: 9, sample_comparison_budget: 9,
            phase: TemplateSearchPhase::Exact, best_candidate_score: Some(0.99),
        }.into_provider_error(capture.clone());
        for (key, value) in capture {
            if key != "degradedReason" {
                assert_eq!(error.payload[&key], value, "{key}");
            }
        }
        assert_eq!(error.code, "budget_exceeded");
        assert_eq!(error.payload["captureDegradedReason"], json!("wgc_capture_failed"));
        assert_eq!(error.payload["degradedReason"], json!("image_match_budget_exceeded"));
        assert_eq!(error.payload["observationCompleted"], json!(false));
        assert_eq!(error.payload["observationStatus"], json!("incomplete"));
        assert_eq!(error.payload["imageMatch"]["bestCandidateScore"], json!(0.99));
        for key in ["verified", "dispatched", "intrusiveFallbackRequired"] {
            assert_eq!(error.payload[key], json!(false), "{key}");
        }
        assert_eq!(error.payload["visualChangeObserved"], Value::Null);
        assert!(error.payload.contains_key("visualChangeObserved"));
        assert!(!error.payload.contains_key("target"));
    }

    #[test]
    fn template_matching_finds_shifted_patch_with_coarse_to_fine() {
        let mut frame = make_solid(120, 90, [240, 240, 240, 255]);
        let mut tpl = make_solid(28, 24, [30, 120, 220, 255]);
        for y in 6..18 {
            for x in 8..20 {
                let off = ((y * 28 + x) * 4) as usize;
                tpl[off..off + 4].copy_from_slice(&[250, 220, 40, 255]);
            }
        }
        blit(&mut frame, 120, 53, 37, &tpl, 28, 24);

        let found = find_template_in_frame(&frame, 120, 90, &tpl, 28, 24, 0.95, None)
            .unwrap().matched.expect("template should match");
        assert_eq!(found.left, 53);
        assert_eq!(found.top, 37);
        assert_eq!(found.width, 28);
        assert_eq!(found.height, 24);
        assert!((found.score - 1.0).abs() < 1e-6);

        let outside =
            find_template_in_frame(&frame, 120, 90, &tpl, 28, 24, 0.95, Some((0, 0, 40, 40)));
        assert!(outside.unwrap().matched.is_none());
    }

    #[test]
    fn template_matching_respects_transparent_mask_pixels() {
        let mut frame = make_solid(40, 40, [10, 10, 10, 255]);
        let mut tpl = make_solid(8, 8, [200, 50, 50, 255]);
        blit(&mut frame, 40, 15, 12, &tpl, 8, 8);
        tpl[0..4].copy_from_slice(&[0, 255, 0, 0]);
        let found = find_template_in_frame(&frame, 40, 40, &tpl, 8, 8, 0.99, None)
            .unwrap().matched.expect("transparent corner should be ignored");
        assert_eq!((found.left, found.top), (15, 12));
        assert!((found.score - 1.0).abs() < 1e-6);
    }

    #[test]
    fn template_matching_recovers_off_grid_high_frequency_matches() {
        for size in [12, 24] {
            let frame_size = size + 16;
            let mut frame = make_solid(frame_size, frame_size, [127, 127, 127, 255]);
            let mut template = make_solid(size, size, [0, 0, 0, 255]);
            for y in 0..size {
                for x in (1..size).step_by(2) {
                    let offset = ((y * size + x) * 4) as usize;
                    template[offset..offset + 4].copy_from_slice(&[255, 255, 255, 255]);
                }
            }
            blit(&mut frame, frame_size, 5, 7, &template, size, size);
            let matched = find_template_in_frame(
                &frame, frame_size, frame_size, &template, size, size, 1.0, None,
            ).unwrap().matched.expect("coarse-grid rejection must not discard an exact off-grid match");
            assert_eq!((matched.left, matched.top), (5, 7), "size={size}");
            assert_eq!(matched.score, 1.0);
        }
    }

    #[test]
    fn template_matching_recovers_matches_outside_the_coarse_shortlist() {
        let size = 24;
        let width = 9 * 28 - 4;
        let template = make_solid(size, size, [0, 0, 0, 255]);
        for decoy_channel in [8, 255] {
            let mut frame = make_solid(width, size, [127, 127, 127, 255]);
            let mut decoy = make_solid(size, size, [decoy_channel, decoy_channel, decoy_channel, 255]);
            for y in (0..size).step_by(2) {
                for x in (0..size).step_by(2) {
                    let offset = ((y * size + x) * 4) as usize;
                    decoy[offset..offset + 4].copy_from_slice(&[0, 0, 0, 255]);
                }
            }
            for index in 0..8 {
                blit(&mut frame, width, index * 28, 0, &decoy, size, size);
            }
            blit(&mut frame, width, 8 * 28, 0, &template, size, size);
            let matched = find_template_in_frame(
                &frame, width, size, &template, size, size, 0.95, None,
            ).unwrap().matched.expect("eight coarse-score ties must not hide a later exact match");
            assert_eq!((matched.left, matched.top), (224, 0), "decoy={decoy_channel}");
            assert_eq!(matched.score, 1.0);
        }
    }

    #[test]
    fn template_matching_uses_full_error_budget_after_coarse_sample_rejection() {
        let size = 24;
        let template = make_solid(size, size, [0, 0, 0, 255]);
        let mut frame = template.clone();
        for y in (0..size).step_by(2) {
            for x in (0..size).step_by(2) {
                let offset = ((y * size + x) * 4) as usize;
                frame[offset..offset + 4].copy_from_slice(&[76, 76, 76, 255]);
            }
        }
        let matched = find_template_in_frame(
            &frame, size, size, &template, size, size, 0.92, None,
        ).unwrap().matched.expect("a sparse sample score must not replace the full masked score");
        assert_eq!((matched.left, matched.top), (0, 0));
        assert!((matched.score - (1.0 - 76.0 / (4.0 * 255.0))).abs() < 1e-12);
    }

    #[test]
    fn template_matching_exact_search_preserves_region_and_transparency() {
        let size = 24;
        let mut frame = make_solid(80, 50, [127, 127, 127, 255]);
        let mut template = make_solid(size, size, [0, 0, 0, 255]);
        for y in 0..size {
            for x in (1..size).step_by(2) {
                let offset = ((y * size + x) * 4) as usize;
                template[offset..offset + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        blit(&mut frame, 80, 45, 17, &template, size, size);
        // A masked pixel must not contribute to either search's exact score.
        template[..4].copy_from_slice(&[42, 73, 99, 127]);
        let matched = find_template_in_frame(
            &frame, 80, 50, &template, size, size, 1.0, Some((40, 12, 34, 34)),
        ).unwrap().matched.unwrap();
        assert_eq!((matched.left, matched.top), (45, 17));
        assert_eq!(matched.score, 1.0);
        assert!(find_template_in_frame(
            &frame, 80, 50, &template, size, size, 1.0, Some((0, 0, 36, 40)),
        ).unwrap().matched.is_none());
    }

    #[test]
    fn compute_frame_diff_counts_only_complete_pixels_across_partial_rows() {
        let a = [0; 24];
        let mut b = [0; 19];
        b[3] = 255;
        b[12] = 30;
        b[16] = 255;
        let diff = compute_frame_diff(&a, &b, 3, 2, 30);
        assert_eq!(diff.sampled_pixels, 4);
        assert_eq!(diff.changed_pixels, 1);
        assert_eq!(diff.changed_bounds, Some((0, 1, 1, 1)));
        assert_eq!(diff.mean_abs_diff, 2.5);
        assert_eq!(compute_frame_diff(&a, &b, 0, 2, 1).sampled_pixels, 0);
    }

    #[test]
    fn compute_frame_diff_detects_identical_and_changed_regions() {
        let a = make_solid(32, 24, [100, 100, 100, 255]);
        let identical = compute_frame_diff(&a, &a, 32, 24, 16);
        assert_eq!(identical.changed_pixels, 0);
        assert_eq!(identical.changed_ratio, 0.0);
        assert_eq!(identical.changed_bounds, None);

        let mut b = a.clone();
        let patch = make_solid(6, 4, [200, 100, 100, 255]);
        blit(&mut b, 32, 10, 8, &patch, 6, 4);
        let diff = compute_frame_diff(&a, &b, 32, 24, 16);
        assert_eq!(diff.changed_pixels, 24);
        assert_eq!(diff.sampled_pixels, 32 * 24);
        assert_eq!(diff.changed_bounds, Some((10, 8, 6, 4)));
        assert!(diff.changed_ratio > 0.03);
    }
}
