//! Windows 11 native WinRT OCR (`Windows.Media.Ocr`) provider for background visual text
//! localization directly over in-memory WGC/PrintWindow RGBA frames.

use serde_json::{Value, json};

use crate::providers::ProviderError;
use crate::providers::screenshot::CaptureOptions;
use crate::types::JsonObject;

/// Bounding rectangle in local frame pixels (or physical screen pixels after offset).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OcrRect {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

impl OcrRect {
    pub fn offset(self, dx: i32, dy: i32) -> Self {
        Self {
            left: self.left.saturating_add(dx),
            top: self.top.saturating_add(dy),
            width: self.width,
            height: self.height,
        }
    }

    pub fn to_bounds_object(self) -> JsonObject {
        crate::providers::bounds_object(
            self.left,
            self.top,
            self.left.saturating_add(self.width),
            self.top.saturating_add(self.height),
        )
    }
}

/// Single recognized OCR word with its frame-relative bounding box.
#[derive(Debug, Clone, PartialEq)]
pub struct OcrWordBox {
    pub text: String,
    pub rect: OcrRect,
}

/// Single recognized OCR line with combined text and union bounding box.
#[derive(Debug, Clone, PartialEq)]
pub struct OcrLineBox {
    pub text: String,
    pub rect: OcrRect,
    pub words: Vec<OcrWordBox>,
}

/// Complete recognized text output from an RGBA frame.
#[derive(Debug, Clone, PartialEq)]
pub struct OcrFrameResult {
    pub language: String,
    pub full_text: String,
    pub lines: Vec<OcrLineBox>,
}

/// Match mode for text search over OCR output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OcrMatchMode {
    #[default]
    Contains,
    Exact,
}

impl OcrMatchMode {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("exact") => Self::Exact,
            _ => Self::Contains,
        }
    }
}

/// Matched OCR item with precision level (`word` vs `line`).
#[derive(Debug, Clone, PartialEq)]
pub struct OcrMatch {
    pub text: String,
    pub rect: OcrRect,
    pub granularity: &'static str,
    pub score: f64,
}

/// Convert RGBA8 bytes into premultiplied BGRA8 bytes for `Windows.Graphics.Imaging.SoftwareBitmap`.
pub fn rgba_to_bgra(rgba: &[u8]) -> Vec<u8> {
    let pixel_count = rgba.len() / 4;
    let mut bgra = vec![0u8; pixel_count * 4];
    for i in 0..pixel_count {
        let off = i * 4;
        bgra[off] = rgba[off + 2];
        bgra[off + 1] = rgba[off + 1];
        bgra[off + 2] = rgba[off];
        bgra[off + 3] = rgba[off + 3];
    }
    bgra
}

/// Find all matches for `needle` across recognized OCR words and lines, ordered by match quality:
/// exact word -> exact line -> substring word -> substring line.
pub fn find_ocr_matches(
    result: &OcrFrameResult,
    needle: &str,
    mode: OcrMatchMode,
    case_sensitive: bool,
) -> Vec<OcrMatch> {
    let query = needle.trim();
    if query.is_empty() {
        return Vec::new();
    }
    let norm_query = if case_sensitive {
        query.to_string()
    } else {
        query.to_lowercase()
    };

    let mut exact_words = Vec::new();
    let mut exact_lines = Vec::new();
    let mut contains_words = Vec::new();
    let mut contains_lines = Vec::new();
    let mut compact_lines = Vec::new();
    let compact_query: String = norm_query.chars().filter(|c| !c.is_whitespace()).collect();

    for line in &result.lines {
        let mut word_matched = false;
        for word in &line.words {
            let word_cmp = if case_sensitive {
                word.text.trim().to_string()
            } else {
                word.text.trim().to_lowercase()
            };
            if word_cmp == norm_query {
                word_matched = true;
                exact_words.push(OcrMatch {
                    text: word.text.clone(),
                    rect: word.rect,
                    granularity: "word",
                    score: 1.0,
                });
            } else if mode == OcrMatchMode::Contains && word_cmp.contains(&norm_query) {
                word_matched = true;
                contains_words.push(OcrMatch {
                    text: word.text.clone(),
                    rect: word.rect,
                    granularity: "word",
                    score: 0.90,
                });
            }
        }
        // Keep the more precise word when its line would duplicate the same location.
        if word_matched && matches!(line.words.as_slice(), [word]
            if word.rect == line.rect && word.text.trim() == line.text.trim()) {
            continue;
        }

        let line_cmp = if case_sensitive {
            line.text.trim().to_string()
        } else {
            line.text.trim().to_lowercase()
        };
        if line_cmp == norm_query {
            exact_lines.push(OcrMatch {
                text: line.text.clone(),
                rect: line.rect,
                granularity: "line",
                score: 0.98,
            });
        } else if mode == OcrMatchMode::Contains && line_cmp.contains(&norm_query) {
            contains_lines.push(OcrMatch {
                text: line.text.clone(),
                rect: line.rect,
                granularity: "line",
                score: 0.85,
            });
        } else if !compact_query.is_empty() {
            // WinRT CJK OCR (e.g. zh-Hans-CN) inserts spaces between characters/tokens
            // such as "确 定" or "H ELLO"; compare whitespace-collapsed text as a fallback.
            let compact_line: String = line_cmp.chars().filter(|c| !c.is_whitespace()).collect();
            let matched = match mode {
                OcrMatchMode::Exact => compact_line == compact_query,
                OcrMatchMode::Contains => compact_line.contains(&compact_query),
            };
            if matched {
                compact_lines.push(OcrMatch {
                    text: line.text.clone(),
                    rect: line.rect,
                    granularity: "line",
                    score: 0.80,
                });
            }
        }
    }

    let mut matches = Vec::new();
    matches.extend(exact_words);
    matches.extend(exact_lines);
    matches.extend(contains_words);
    matches.extend(contains_lines);
    matches.extend(compact_lines);
    matches
}

pub(crate) fn parse_occurrence(value: &serde_json::Value) -> Result<usize, &'static str> {
    crate::plan::integral_json_usize(value)
        .ok_or("OCR query.occurrence must be a non-negative integer representable as usize.")
}

fn ocr_validation_error(input_path: &str, degraded_reason: &str, message: &str) -> ProviderError {
    let mut payload = JsonObject::new();
    payload.insert("ok".to_string(), json!(false));
    payload.insert("code".to_string(), json!("validation_failed"));
    payload.insert("route".to_string(), json!("winrt-ocr"));
    payload.insert("inputPath".to_string(), json!(input_path));
    payload.insert("degradedReason".to_string(), json!(degraded_reason));
    payload.insert("message".to_string(), json!(message));
    crate::providers::screenshot::mark_capture_not_attempted(&mut payload);
    payload.insert("minimizedWakeAttempted".to_string(), json!(false));
    payload.insert("minimizedWakeApplied".to_string(), json!(false));
    payload.insert("wokeFromMinimized".to_string(), json!(false));
    ProviderError::new("validation_failed", message, payload)
}

#[cfg_attr(not(windows), allow(dead_code))]
struct OcrQuery<'a> {
    text: &'a str,
    capture_options: CaptureOptions,
    language: Option<&'a str>,
    mode: OcrMatchMode,
    case_sensitive: bool,
    occurrence: usize,
}

// The caller resolves the window separately: a workflow may bind it at execution time.
fn parse_ocr_query(query: &JsonObject) -> Result<OcrQuery<'_>, ProviderError> {
    if let Some(val) = query.get("text")
        && !val.is_string()
    {
        return Err(ocr_validation_error(
            "$.query.text",
            "ocr_query_text_invalid",
            "OCR query.text must be a non-empty string when provided.",
        ));
    }
    if let Some(val) = query.get("name")
        && !val.is_string()
    {
        return Err(ocr_validation_error(
            "$.query.name",
            "ocr_query_text_invalid",
            "OCR query.name must be a string when provided.",
        ));
    }
    let text_from_text = query
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if query.contains_key("text") && text_from_text.is_none() {
        return Err(ocr_validation_error(
            "$.query.text",
            "ocr_query_text_invalid",
            "OCR query.text must not be empty.",
        ));
    }
    let text = match text_from_text.or_else(|| {
        query
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }) {
        Some(text) => text,
        None => {
            let path = if query.contains_key("name") {
                "$.query.name"
            } else {
                "$.query.text"
            };
            return Err(ocr_validation_error(
                path,
                "ocr_query_text_invalid",
                "OCR target.resolve requires query.windowHandleHash and query.text.",
            ));
        }
    };

    let capture_options = CaptureOptions::for_visual_query(query)?;
    let language = match query.get("language") {
        None => None,
        Some(Value::String(raw)) if !raw.trim().is_empty() => Some(raw.trim()),
        Some(_) => {
            return Err(ocr_validation_error(
                "$.query.language",
                "ocr_query_language_invalid",
                "OCR query.language must be a non-empty string when provided.",
            ));
        }
    };
    let mode = match query.get("matchMode") {
        None => OcrMatchMode::Contains,
        Some(Value::String(raw)) => match raw.trim().to_ascii_lowercase().as_str() {
            "contains" => OcrMatchMode::Contains,
            "exact" => OcrMatchMode::Exact,
            _ => {
                return Err(ocr_validation_error(
                    "$.query.matchMode",
                    "ocr_query_match_mode_invalid",
                    "OCR query.matchMode must be 'contains' or 'exact'.",
                ));
            }
        },
        Some(_) => {
            return Err(ocr_validation_error(
                "$.query.matchMode",
                "ocr_query_match_mode_invalid",
                "OCR query.matchMode must be 'contains' or 'exact'.",
            ));
        }
    };
    let case_sensitive = match query.get("caseSensitive") {
        None => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => {
            return Err(ocr_validation_error(
                "$.query.caseSensitive",
                "ocr_query_case_sensitive_invalid",
                "OCR query.caseSensitive must be a boolean.",
            ));
        }
    };
    let occurrence = match query.get("occurrence") {
        None => 0usize,
        Some(value) => parse_occurrence(value).map_err(|message| {
            ocr_validation_error(
                "$.query.occurrence",
                "ocr_query_occurrence_invalid",
                message,
            )
        })?,
    };
    Ok(OcrQuery { text, capture_options, language, mode, case_sensitive, occurrence })
}

pub(crate) fn check_ocr_query(query: &JsonObject) -> Result<(), ProviderError> {
    parse_ocr_query(query).map(|_| ())
}

#[cfg(windows)]
mod imp {
    use std::sync::OnceLock;
    use std::time::Instant;

    use serde_json::{Value, json};
    use windows::Globalization::Language;
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::DataWriter;
    use windows::core::HSTRING;

    use super::{
        OcrFrameResult, OcrLineBox, OcrMatchMode, OcrRect, OcrWordBox, find_ocr_matches,
        OcrQuery, ocr_validation_error, parse_ocr_query, rgba_to_bgra,
    };
    use crate::providers::ProviderError;
    use crate::providers::screenshot::{CaptureOptions, CaptureRegion, VisualCapture};
    use crate::providers::window::SessionObservation;
    use crate::providers::winrt::{
        NativeCleanupLog, NativeCleanupReport, WinRtApartmentGuard, WinRtCloseGuard, pin_system_module,
    };
    use crate::result::trace_id;
    use crate::types::JsonObject;

    fn create_ocr_engine(language_tag: Option<&str>) -> Result<(OcrEngine, String), ProviderError> {
        if let Some(tag) = language_tag.map(str::trim).filter(|s| !s.is_empty()) {
            let lang = Language::CreateLanguage(&HSTRING::from(tag))
                .map_err(|e| ProviderError::unavailable(format!("Invalid OCR language '{tag}': {e}")))?;
            let engine = OcrEngine::TryCreateFromLanguage(&lang).map_err(|e| {
                ProviderError::unavailable(format!(
                    "Windows.Media.Ocr does not have language pack '{tag}' installed: {e}"
                ))
            })?;
            let resolved = engine
                .RecognizerLanguage()
                .and_then(|l| l.LanguageTag())
                .map(|s| s.to_string())
                .unwrap_or_else(|_| tag.to_string());
            return Ok((engine, resolved));
        }

        if let Ok(engine) = OcrEngine::TryCreateFromUserProfileLanguages() {
            let resolved = engine
                .RecognizerLanguage()
                .and_then(|l| l.LanguageTag())
                .map(|s| s.to_string())
                .unwrap_or_else(|_| "user-profile".to_string());
            return Ok((engine, resolved));
        }

        let langs = OcrEngine::AvailableRecognizerLanguages()
            .map_err(|e| ProviderError::unavailable(format!("Failed querying OCR languages: {e}")))?;
        let count = langs.Size().unwrap_or(0);
        if count == 0 {
            return Err(ProviderError::unavailable(
                "No Windows.Media.Ocr language packs are installed on this system.",
            ));
        }
        let first = langs
            .GetAt(0)
            .map_err(|e| ProviderError::unavailable(format!("Failed reading OCR language: {e}")))?;
        let tag = first
            .LanguageTag()
            .map(|s| s.to_string())
            .unwrap_or_else(|_| "default".to_string());
        let engine = OcrEngine::TryCreateFromLanguage(&first)
            .map_err(|e| ProviderError::unavailable(format!("Failed creating OCR engine: {e}")))?;
        Ok((engine, tag))
    }

    /// Run native Windows 11 WinRT OCR on an in-memory RGBA8 buffer.
    pub fn recognize_rgba_buffer(
        rgba: &[u8],
        width: u32,
        height: u32,
        language_tag: Option<&str>,
    ) -> Result<OcrFrameResult, ProviderError> {
        recognize_rgba_buffer_with_cleanup(rgba, width, height, language_tag)
            .map(|(result, _)| result)
    }

    fn recognize_rgba_buffer_with_cleanup(
        rgba: &[u8],
        width: u32,
        height: u32,
        language_tag: Option<&str>,
    ) -> Result<(OcrFrameResult, JsonObject), ProviderError> {
        let cleanup = NativeCleanupLog::default();
        let result = recognize_rgba_buffer_dispatch(rgba, width, height, language_tag, &cleanup);
        // All resource guards have left the dispatch scope before cleanup is sampled.
        complete_ocr_recognition(result, cleanup.snapshot())
    }

    fn complete_ocr_recognition(
        result: Result<OcrFrameResult, ProviderError>,
        cleanup: NativeCleanupReport,
    ) -> Result<(OcrFrameResult, JsonObject), ProviderError> {
        let cleanup_failed = cleanup.has_failure();
        let cleanup_payload = cleanup.payload();
        match result {
            Err(mut err) => {
                err.payload.insert("ocrCleanup".to_string(), Value::Object(cleanup_payload));
                err.payload.entry("ocrRecognitionAttempted".to_string()).or_insert(json!(false));
                err.payload.entry("ocrRecognitionCompleted".to_string()).or_insert(json!(false));
                err.payload.entry("ocrResultDelivered".to_string()).or_insert(json!(false));
                Err(err)
            }
            Ok(_) if cleanup_failed => {
                let mut err = ProviderError::unavailable(
                    "OCR recognition completed, but native cleanup failed or could not be observed.",
                );
                err.payload.insert("ocrCleanup".to_string(), Value::Object(cleanup_payload));
                err.payload.insert("ocrRecognitionAttempted".to_string(), json!(true));
                err.payload.insert("ocrRecognitionCompleted".to_string(), json!(true));
                err.payload.insert("ocrResultDelivered".to_string(), json!(false));
                err.payload.insert("observationCompleted".to_string(), json!(false));
                err.payload.insert("observationStatus".to_string(), json!("unavailable"));
                err.payload.insert("degradedReason".to_string(), json!("ocr_native_cleanup_failed"));
                Err(err)
            }
            Ok(result) => Ok((result, cleanup_payload)),
        }
    }

    fn attach_ocr_recognition_evidence(payload: &mut JsonObject, cleanup: &JsonObject) {
        payload.insert("ocrCleanup".to_string(), Value::Object(cleanup.clone()));
        payload.insert("ocrRecognitionAttempted".to_string(), json!(true));
        payload.insert("ocrRecognitionCompleted".to_string(), json!(true));
        payload.insert("ocrResultDelivered".to_string(), json!(true));
    }

    fn attach_ocr_session_observation(
        payload: &mut JsonObject,
        observation: SessionObservation,
        route_safe: bool,
    ) {
        observation.attach_with_prior(payload, route_safe);
    }

    fn ocr_dimension_limit() -> Result<u32, ProviderError> {
        // windows-rs caches the agile OCR factory across apartment teardown.
        static OCR_RUNTIME_PIN: OnceLock<Result<(), String>> = OnceLock::new();
        OCR_RUNTIME_PIN.get_or_init(|| pin_system_module("Windows.Media.Ocr.dll"))
            .clone().map_err(ProviderError::unavailable)?;
        OcrEngine::MaxImageDimension()
            .map_err(|e| ProviderError::unavailable(format!("OCR MaxImageDimension failed: {e}")))
    }

    fn validate_ocr_dimensions(width: u32, height: u32, limit: u32) -> Result<(), ProviderError> {
        if width <= limit && height <= limit {
            return Ok(());
        }
        let mut error = ProviderError::unavailable(format!(
            "OCR frame {width}x{height} exceeds the WinRT limit of {limit} pixels per side.",
        ));
        error.payload.insert("degradedReason".into(), json!("ocr_image_dimension_exceeded"));
        error.payload.insert("ocrMaxImageDimension".into(), json!(limit));
        error.payload.insert("ocrImageDimensions".into(), json!({"width": width, "height": height}));
        Err(error)
    }

    fn recognize_rgba_buffer_dispatch(
        rgba: &[u8],
        width: u32,
        height: u32,
        language_tag: Option<&str>,
        cleanup: &NativeCleanupLog,
    ) -> Result<OcrFrameResult, ProviderError> {
        let rgba = (width as usize).checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .filter(|&bytes| bytes != 0)
            .and_then(|bytes| rgba.get(..bytes))
            .ok_or_else(|| ProviderError::unavailable("Invalid RGBA frame buffer for OCR."))?;
        let _apartment = WinRtApartmentGuard::initialize_mta()
            .map_err(|e| ProviderError::unavailable(format!("OCR RoInitialize(MTA) failed: {e}")))?;
        let limit = ocr_dimension_limit()?;
        validate_ocr_dimensions(width, height, limit)?;
        let (engine, lang_name) = create_ocr_engine(language_tag)?;

        let writer = DataWriter::new()
            .map_err(|e| ProviderError::unavailable(format!("DataWriter::new failed: {e}")))?;
        let writer = WinRtCloseGuard::new(writer, DataWriter::Close, "DataWriter.Close", cleanup);
        writer
            .WriteBytes(&rgba_to_bgra(rgba))
            .map_err(|e| ProviderError::unavailable(format!("DataWriter::WriteBytes failed: {e}")))?;
        let buffer = writer
            .DetachBuffer()
            .map_err(|e| ProviderError::unavailable(format!("DataWriter::DetachBuffer failed: {e}")))?;

        let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
            &buffer,
            BitmapPixelFormat::Bgra8,
            width as i32,
            height as i32,
        )
        .map_err(|e| ProviderError::unavailable(format!("SoftwareBitmap creation failed: {e}")))?;
        let bitmap = WinRtCloseGuard::new(bitmap, SoftwareBitmap::Close, "SoftwareBitmap.Close", cleanup);

        recognize_bitmap(&engine, &bitmap, lang_name).map_err(|mut error| {
            error.payload.insert("ocrRecognitionAttempted".to_string(), json!(true));
            error
        })
    }

    fn enclose_word_rect(rect: windows::Foundation::Rect) -> OcrRect {
        let left = rect.X.floor() as i32;
        let top = rect.Y.floor() as i32;
        // Add in f64 so f32 addition cannot round a fractional edge inward.
        let right = (f64::from(rect.X) + f64::from(rect.Width)).ceil() as i32;
        let bottom = (f64::from(rect.Y) + f64::from(rect.Height)).ceil() as i32;
        OcrRect {
            left,
            top,
            width: right.saturating_sub(left).max(1),
            height: bottom.saturating_sub(top).max(1),
        }
    }

    fn project_match_bounds(
        local: OcrRect, region: Option<CaptureRegion>, frame_left: i32, frame_top: i32,
    ) -> (OcrRect, OcrRect) {
        // The crop has already checked both offsets against the captured frame.
        let frame = region.map_or(local, |r| local.offset(r.left as i32, r.top as i32));
        (frame, frame.offset(frame_left, frame_top))
    }

    fn recognize_bitmap(
        engine: &OcrEngine, bitmap: &SoftwareBitmap, lang_name: String,
    ) -> Result<OcrFrameResult, ProviderError> {
        let op = engine
            .RecognizeAsync(bitmap)
            .map_err(|e| ProviderError::unavailable(format!("OcrEngine::RecognizeAsync failed: {e}")))?;
        let res = op
            .get()
            .map_err(|e| ProviderError::unavailable(format!("OcrEngine recognition wait failed: {e}")))?;

        let full_text = res.Text()
            .map(|s| s.to_string())
            .map_err(|error| ProviderError::unavailable(format!("OCR result text read failed: {error}")))?;
        let mut lines = Vec::new();
        {
            let line_vec = res.Lines()
                .map_err(|error| ProviderError::unavailable(format!("OCR result lines read failed: {error}")))?;
            let line_count = line_vec.Size()
                .map_err(|error| ProviderError::unavailable(format!("OCR line count read failed: {error}")))?;
            for i in 0..line_count {
                let line = line_vec.GetAt(i)
                    .map_err(|error| ProviderError::unavailable(format!("OCR line {i} read failed: {error}")))?;
                let line_text = line.Text().map(|s| s.to_string())
                    .map_err(|error| ProviderError::unavailable(format!("OCR line {i} text read failed: {error}")))?;
                let mut words = Vec::new();
                let mut min_x = i32::MAX;
                let mut min_y = i32::MAX;
                let mut max_x = i32::MIN;
                let mut max_y = i32::MIN;
                {
                    let word_vec = line.Words()
                        .map_err(|error| ProviderError::unavailable(format!("OCR line {i} words read failed: {error}")))?;
                    let word_count = word_vec.Size()
                        .map_err(|error| ProviderError::unavailable(format!("OCR line {i} word count read failed: {error}")))?;
                    for j in 0..word_count {
                        let word = word_vec.GetAt(j)
                            .map_err(|error| ProviderError::unavailable(format!("OCR word {i}:{j} read failed: {error}")))?;
                        let wtext = word.Text().map(|s| s.to_string())
                            .map_err(|error| ProviderError::unavailable(format!("OCR word {i}:{j} text read failed: {error}")))?;
                        let rect = word.BoundingRect()
                            .map_err(|error| ProviderError::unavailable(format!("OCR word {i}:{j} bounds read failed: {error}")))?;
                        let rect = enclose_word_rect(rect);
                        min_x = min_x.min(rect.left);
                        min_y = min_y.min(rect.top);
                        max_x = max_x.max(rect.left.saturating_add(rect.width));
                        max_y = max_y.max(rect.top.saturating_add(rect.height));
                        words.push(OcrWordBox {
                            text: wtext,
                            rect,
                        });
                    }
                }
                let line_rect = if min_x <= max_x && min_y <= max_y {
                    OcrRect {
                        left: min_x,
                        top: min_y,
                        width: max_x.saturating_sub(min_x),
                        height: max_y.saturating_sub(min_y),
                    }
                } else {
                    OcrRect {
                        left: 0,
                        top: 0,
                        width: 0,
                        height: 0,
                    }
                };
                lines.push(OcrLineBox {
                    text: line_text,
                    rect: line_rect,
                    words,
                });
            }
        }

        Ok(OcrFrameResult {
            language: lang_name,
            full_text,
            lines,
        })
    }

    /// Capture a background window in-memory and locate text via Windows 11 native WinRT OCR.
    pub fn ocr_find_in_window(query: &JsonObject) -> Result<JsonObject, ProviderError> {
        ocr_find_with_target(query, VisualCapture::Single)
    }

    pub(crate) fn ocr_find_with_target(
        query: &JsonObject, target: VisualCapture<'_>,
    ) -> Result<JsonObject, ProviderError> {
        observe_ocr(|| ocr_find_in_window_dispatch(query, target).map(|payload| ((), payload)))
            .map(|(_, payload)| payload)
    }

    fn observe_ocr<T>(
        run: impl FnOnce() -> Result<(T, JsonObject), ProviderError>,
    ) -> Result<(T, JsonObject), ProviderError> {
        let before = crate::providers::window::SessionSnapshot::capture();
        let mut result = run();
        let observation = crate::providers::window::SessionSnapshot::capture().observation_since(before);
        let payload = match &mut result {
            Ok((_, payload)) => payload,
            Err(err) => {
                err.payload.entry("route".to_string()).or_insert(json!("winrt-ocr"));
                for key in ["ocrRecognitionAttempted", "ocrRecognitionCompleted", "ocrResultDelivered"] {
                    err.payload.entry(key.to_string()).or_insert(json!(false));
                }
                err.payload.entry("observationCompleted".to_string()).or_insert(json!(false));
                err.payload.entry("observationStatus".to_string()).or_insert(json!("unavailable"));
                &mut err.payload
            }
        };
        payload.insert("dispatched".to_string(), json!(false));
        payload.insert("verified".to_string(), json!(false));
        payload.insert("visualChangeObserved".to_string(), Value::Null);
        let route_safe = payload.get("backgroundSafe").and_then(Value::as_bool).unwrap_or(true);
        attach_ocr_session_observation(payload, observation, route_safe);
        if let Some(target) = payload.get_mut("target").and_then(Value::as_object_mut) {
            attach_ocr_session_observation(target, observation, route_safe);
        }
        result
    }

    struct WindowRecognition {
        ocr: OcrFrameResult,
        region: Option<CaptureRegion>,
        left: i32,
        top: i32,
        evidence: JsonObject,
    }

    fn recognize_window(
        target: VisualCapture<'_>, window_hash: &str, options: CaptureOptions, language: Option<&str>,
        region: Option<&Value>, region_path: &str,
    ) -> Result<WindowRecognition, ProviderError> {
        let region = region.map(|value| CaptureRegion::parse(value, region_path))
            .transpose().map_err(|path| ocr_validation_error(
                &path, "ocr_region_invalid", &format!(
                    "OCR {} requires nonnegative integer offsets and positive integer dimensions.",
                    region_path.trim_start_matches("$."),
                ),
            ))?;
        let mut frame = target.capture(window_hash, options)?;
        // Record full capture dimensions and byte count before compacting the owned pixels.
        let mut evidence = JsonObject::new();
        frame.attach_capture_evidence(&mut evidence);
        if let Some(region) = region {
            evidence.insert("ocrRegion".into(), json!(region));
        }
        let with_capture = |mut err: ProviderError| {
            for (key, value) in &evidence {
                err.payload.entry(key.clone()).or_insert_with(|| value.clone());
            }
            err
        };
        let (width, height) = if let Some(region) = region {
            region.crop_for_recognition(frame.width, frame.height, &mut frame.rgba).map_err(|mut err| {
                if err.code == "validation_failed" {
                    err.payload.insert("inputPath".into(), json!(region_path));
                }
                with_capture(err)
            })?;
            (region.width, region.height)
        } else {
            (frame.width, frame.height)
        };
        let (ocr, cleanup) = recognize_rgba_buffer_with_cleanup(&frame.rgba, width, height, language)
            .map_err(with_capture)?;
        attach_ocr_recognition_evidence(&mut evidence, &cleanup);
        evidence.insert("language".into(), json!(ocr.language));
        Ok(WindowRecognition { ocr, region, left: frame.left, top: frame.top, evidence })
    }

    pub(crate) fn ocr_read_window(query: &JsonObject) -> Result<(Vec<Value>, JsonObject), ProviderError> {
        observe_ocr(|| {
            let started = Instant::now();
            let hash = query.get("windowHandleHash").and_then(Value::as_str).map(str::trim)
                .filter(|hash| !hash.is_empty()).ok_or_else(|| ocr_validation_error(
                    "$.windowHandleHash", "ocr_query_window_handle_hash_invalid", "ocr.read requires windowHandleHash.",
                ))?;
            let recognition = recognize_window(
                VisualCapture::Single, hash, CaptureOptions::default(),
                query.get("language").and_then(Value::as_str), query.get("region"), "$.region",
            )?;
            let (items, mut metadata) = ocr_read_page(recognition, query);
            metadata.insert("latencyMs".into(), json!(started.elapsed().as_millis() as u64));
            Ok((items, metadata))
        })
    }

    fn ocr_read_page(recognition: WindowRecognition, query: &JsonObject) -> (Vec<Value>, JsonObject) {
        let WindowRecognition { ocr, region, left, top, mut evidence } = recognition;
        // The tool schema accepts integral JSON numbers including 1.0.
        let offset = query.get("offset").and_then(Value::as_f64).unwrap_or(0.0) as usize;
        let limit = query.get("limit").and_then(Value::as_f64).unwrap_or(20.0) as usize;
        let entry = |index: usize, text: &str, rect| {
            let (frame, screen) = project_match_bounds(rect, region, left, top);
            let end = text.char_indices().nth(512).map(|(pos, _)| pos);
            json!({
                "index":index, "text":&text[..end.unwrap_or(text.len())], "textTruncated":end.is_some(),
                "frameBounds":frame.to_bounds_object(), "bounds":screen.to_bounds_object(),
            })
        };
        let (items, total): (Vec<Value>, usize) = if query.get("granularity").and_then(Value::as_str) == Some("word") {
            let total: usize = ocr.lines.iter().map(|line| line.words.len()).sum();
            evidence.insert("granularity".into(), json!("word"));
            evidence.insert("totalWords".into(), json!(total));
            // Flatten before paging so a page can start or end inside a line.
            let words = ocr.lines.iter().enumerate().flat_map(|(line_index, line)| {
                line.words.iter().enumerate().map(move |(word_index, word)| (line_index, word_index, word))
            });
            let page = words.enumerate().skip(offset).take(limit).map(|(index, (line_index, word_index, word))| {
                let mut item = entry(index, &word.text, word.rect);
                item["lineIndex"] = json!(line_index);
                item["wordIndex"] = json!(word_index);
                item
            }).collect();
            (page, total)
        } else {
            evidence.insert("granularity".into(), json!("line"));
            let page = ocr.lines.iter().enumerate().skip(offset).take(limit)
                .map(|(index, line)| entry(index, &line.text, line.rect)).collect();
            (page, ocr.lines.len())
        };
        evidence.insert("provider".into(), json!("windows-rust"));
        evidence.insert("route".into(), json!("winrt-ocr"));
        let next = offset + items.len();
        evidence.insert("totalLines".into(), json!(ocr.lines.len()));
        evidence.insert("offset".into(), json!(offset));
        evidence.insert("limitedTo".into(), json!(limit));
        evidence.insert("truncated".into(), json!(next < total));
        if next < total {
            evidence.insert("nextOffset".into(), json!(next));
        }
        evidence.insert("textTruncated".into(), json!(items.iter().any(|item| item["textTruncated"] == true)));
        evidence.insert("observationCompleted".into(), json!(true));
        evidence.insert("observationStatus".into(), json!("read"));
        (items, evidence)
    }

    fn ocr_find_in_window_dispatch(
        query: &JsonObject, target: VisualCapture<'_>,
    ) -> Result<JsonObject, ProviderError> {
        let started = Instant::now();

        let window_hash = match query.get("windowHandleHash") {
            Some(Value::String(raw)) if !raw.trim().is_empty() => raw.trim(),
            _ => {
                return Err(ocr_validation_error(
                    "$.query.windowHandleHash",
                    "ocr_query_window_handle_hash_invalid",
                    "OCR target.resolve requires query.windowHandleHash and query.text.",
                ));
            }
        };
        let OcrQuery { text, capture_options, language, mode, case_sensitive, occurrence } =
            parse_ocr_query(query)?;

        let recognition = recognize_window(
            target, window_hash, capture_options, language, query.get("region"), "$.query.region",
        )?;
        resolve_recognized_text(recognition, window_hash, text, mode, case_sensitive, occurrence, started)
    }

    fn resolve_recognized_text(
        recognition: WindowRecognition, window_hash: &str, text: &str, mode: OcrMatchMode,
        case_sensitive: bool, occurrence: usize, started: Instant,
    ) -> Result<JsonObject, ProviderError> {
        let WindowRecognition { ocr, region, left, top, evidence } = recognition;
        let matches = find_ocr_matches(&ocr, text, mode, case_sensitive);
        let Some(chosen) = matches.get(occurrence) else {
            // This diagnostic also reaches summaries, wait observations and workflow receipts.
            // Keep unrelated OCR text and the requested search string out of it.
            let mut payload = evidence;
            let message = if matches.is_empty() {
                "OCR did not find the requested text in the target window.".to_string()
            } else {
                format!("OCR found {} candidates, but zero-based occurrence {occurrence} is out of range.", matches.len())
            };
            payload.insert("ok".to_string(), json!(false));
            payload.insert("code".to_string(), json!("target_not_found"));
            payload.insert("route".to_string(), json!("winrt-ocr"));
            payload.insert("observationCompleted".to_string(), json!(true));
            payload.insert("observationStatus".to_string(), json!("not_found"));
            payload.insert("matchCount".to_string(), json!(matches.len()));
            payload.insert("occurrence".to_string(), json!(occurrence));
            payload.insert("totalLines".to_string(), json!(ocr.lines.len()));
            payload.insert("message".to_string(), json!(message));
            return Err(ProviderError::new("target_not_found", message, payload));
        };

        let (frame_rect, screen_rect) = project_match_bounds(chosen.rect, region, left, top);
        let target_id = format!("ocr:{}", trace_id());
        let mut target = JsonObject::new();
        target.insert("targetId".to_string(), json!(target_id));
        target.insert("kind".to_string(), json!("ocr"));
        target.insert("route".to_string(), json!("ocr"));
        target.insert("windowHandleHash".to_string(), json!(window_hash));
        target.insert("text".to_string(), json!(chosen.text));
        target.insert("granularity".to_string(), json!(chosen.granularity));
        target.insert("occurrence".to_string(), json!(occurrence));
        target.insert("matchCount".to_string(), json!(matches.len()));
        target.insert("score".to_string(), json!(chosen.score));
        target.extend(evidence.clone());
        target.insert("bounds".to_string(), Value::Object(screen_rect.to_bounds_object()));
        target.insert(
            "frameBounds".to_string(),
            Value::Object(frame_rect.to_bounds_object()),
        );

        let mut out = JsonObject::new();
        out.insert("ok".to_string(), json!(true));
        out.insert("provider".to_string(), json!("windows-rust"));
        out.insert("route".to_string(), json!("winrt-ocr"));
        out.extend(evidence);
        out.insert("observationCompleted".to_string(), json!(true));
        out.insert("observationStatus".to_string(), json!("found"));
        out.insert("matchCount".to_string(), json!(matches.len()));
        out.insert("occurrence".to_string(), json!(occurrence));
        out.insert("latencyMs".to_string(), json!(started.elapsed().as_millis() as u64));
        out.insert("target".to_string(), Value::Object(target));
        Ok(out)
    }

    #[cfg(test)]
    mod cleanup_tests {
        use super::*;

        #[test]
        fn ocr_word_bounds_round_outward_at_each_edge() {
            for ((x, y, width, height), (left, top, w, h)) in [
                ((10.0, 20.0, 2.0, 3.0), (10, 20, 2, 3)),
                ((10.75, 20.75, 2.5, 2.5), (10, 20, 4, 4)),
                ((10.75, 20.75, 2.25, 2.25), (10, 20, 3, 3)),
                ((10.875, 20.25, 0.25, 0.125), (10, 20, 2, 1)),
                ((-10.25, -20.75, 2.5, 2.5), (-11, -21, 4, 3)),
                ((1023.75, 1023.75, 0.250_030_52, 0.250_030_52), (1023, 1023, 2, 2)),
                ((10.0, 20.0, 0.0, 0.0), (10, 20, 1, 1)),
            ] {
                let rect = windows::Foundation::Rect { X: x, Y: y, Width: width, Height: height };
                assert_eq!(
                    enclose_word_rect(rect),
                    OcrRect { left, top, width: w, height: h },
                    "{rect:?}",
                );
            }
        }

        #[test]
        fn ocr_word_bounds_enclose_fractional_edges_before_screen_offset() {
            let rect = enclose_word_rect(windows::Foundation::Rect {
                X: 10.75, Y: 20.75, Width: 2.5, Height: 2.5,
            });
            assert_eq!(rect, OcrRect { left: 10, top: 20, width: 4, height: 4 });
            let screen = rect.offset(-100, 200).to_bounds_object();
            assert_eq!(screen["left"], -90);
            assert_eq!(screen["top"], 220);
            assert_eq!(screen["width"], 4);
            assert_eq!(screen["height"], 4);
        }

        #[test]
        fn ocr_region_projects_matches_into_full_frame_and_negative_screen_coordinates() {
            let local = OcrRect { left: 15, top: 10, width: 90, height: 25 };
            let region = CaptureRegion { left: 35, top: 120, width: 290, height: 74 };
            let (frame, screen) = project_match_bounds(local, Some(region), -438, -318);
            assert_eq!(frame, OcrRect { left: 50, top: 130, ..local });
            assert_eq!(screen, OcrRect { left: -388, top: -188, ..local });
            assert_eq!(project_match_bounds(frame, None, -438, -318), (frame, screen));
        }

        fn acknowledge_close(_: &()) -> windows::core::Result<()> {
            Ok(())
        }

        fn reject_close(_: &()) -> windows::core::Result<()> {
            Err(windows::core::Error::new(
                windows::Win32::Foundation::E_FAIL,
                "synthetic OCR close refusal",
            ))
        }

        fn sample_recognition() -> OcrFrameResult {
            OcrFrameResult {
                language: "en-US".to_string(),
                full_text: "Save".to_string(),
                lines: Vec::new(),
            }
        }

        fn complete_with_fake_closes(
            recognition: Result<OcrFrameResult, ProviderError>,
            reject_bitmap: bool,
        ) -> Result<(OcrFrameResult, JsonObject), ProviderError> {
            let cleanup = NativeCleanupLog::default();
            let result = {
                let _writer = WinRtCloseGuard::new(
                    (), acknowledge_close, "DataWriter.Close", &cleanup,
                );
                let bitmap_close: fn(&()) -> windows::core::Result<()> = if reject_bitmap {
                    reject_close
                } else {
                    acknowledge_close
                };
                let _bitmap = WinRtCloseGuard::new(
                    (), bitmap_close, "SoftwareBitmap.Close", &cleanup,
                );
                recognition
            };
            complete_ocr_recognition(result, cleanup.snapshot())
        }

        #[test]
        fn ocr_miss_keeps_counts_without_returning_the_query_or_recognized_text() {
            let tool = crate::catalog::tool_by_name("target.resolve").unwrap();
            for (query, occurrence, count) in [("PrivateNeedle", 0, 0), ("PrivateLabel", 1, 1)] {
                let mut ocr = sample_recognition();
                ocr.lines = ["PrivateLabel", "UnrelatedContent"].into_iter().map(|text| OcrLineBox {
                    text: text.into(), rect: OcrRect { left: 3, top: 4, width: 70, height: 12 }, words: Vec::new(),
                }).collect();
                let recognition = WindowRecognition {
                    ocr, region: None, left: 0, top: 0,
                    evidence: json!({"ocrResultDelivered":true, "captureRoute":"fixture"}).as_object().unwrap().clone(),
                };
                let err = resolve_recognized_text(
                    recognition, "fixture", query, OcrMatchMode::Exact, false, occurrence, Instant::now(),
                ).unwrap_err();
                assert_eq!(err.code, "target_not_found");
                let raw = crate::result::failure(
                    &tool, crate::result::now_ms(), &err.code, err.message, "Check OCR settings.", err.payload, true,
                );
                for level in ["summary", "standard", "debug"] {
                    let output = crate::result::apply_evidence_level(raw.clone(), Some(level), None);
                    let evidence = &output["evidence"];
                    assert_eq!(evidence["observationCompleted"], true);
                    assert_eq!(evidence["observationStatus"], "not_found");
                    assert_eq!(evidence["matchCount"], count);
                    assert_eq!(evidence["occurrence"], occurrence);
                    assert_eq!(evidence["totalLines"], 2);
                    assert_eq!(evidence["ocrResultDelivered"], true);
                    assert_eq!(evidence["captureRoute"], "fixture");
                    let serialized = serde_json::to_string(&output).unwrap();
                    for marker in ["PrivateNeedle", "PrivateLabel", "UnrelatedContent", "recognizedLines"] {
                        assert!(!serialized.contains(marker), "unexpected OCR text at {level}");
                    }
                }
            }
        }

        #[test]
        fn ocr_read_pages_preserve_line_indices_unicode_and_full_frame_coordinates() {
            let exact = "汉🦀".repeat(256);
            let sample = |text: String| OcrLineBox {
                text, rect: OcrRect { left: 8, top: 5, width: 45, height: 12 }, words: Vec::new(),
            };
            let mut ocr = sample_recognition();
            ocr.lines = vec![sample("first".into()), sample(exact.clone()), sample(format!("{exact}尾")), sample("last".into())];
            let recognition = WindowRecognition {
                ocr, left: -140, top: -80, evidence: JsonObject::new(),
                region: Some(CaptureRegion { left: 20, top: 30, width: 100, height: 60 }),
            };
            let query = json!({"offset":1.0, "limit":2.0});
            let (lines, metadata) = ocr_read_page(recognition, query.as_object().unwrap());
            assert_eq!(metadata["totalLines"], 4);
            assert_eq!(metadata["granularity"], "line");
            assert!(!metadata.contains_key("totalWords"));
            assert_eq!(metadata["nextOffset"], 3);
            assert_eq!(metadata["textTruncated"], true);
            assert_eq!(lines.len(), 2);
            for (i, line) in lines.iter().enumerate() {
                assert_eq!(line["index"], i + 1);
                assert_eq!(line["text"], exact);
                assert_eq!(line["textTruncated"], i == 1);
                assert_eq!(line["frameBounds"]["left"], 28);
                assert_eq!(line["frameBounds"]["top"], 35);
                assert_eq!(line["bounds"]["left"], -112);
                assert_eq!(line["bounds"]["top"], -45);
            }
            let diagnostics = serde_json::to_string(&metadata).unwrap();
            for text in ["Save", "first", "汉", "last"] {
                assert!(!diagnostics.contains(text));
            }
        }

        #[test]
        fn ocr_read_word_pages_cross_lines_and_project_individual_word_bounds() {
            let page = |offset: u32| {
                let mut ocr = sample_recognition();
                let word = |text: String, left, top| OcrWordBox {
                    text, rect: OcrRect { left, top, width: 12, height: 8 },
                };
                let line = |words| OcrLineBox {
                    text: "line only".into(), words, rect: OcrRect { left: 0, top: 0, width: 60, height: 22 },
                };
                ocr.lines = vec![
                    line(vec![word("first".into(), 1, 1), word("汉🦀".repeat(257), 20, 1)]),
                    line(Vec::new()),
                    line(vec![word("next".into(), 4, 12), word("last".into(), 21, 12)]),
                ];
                let recognition = WindowRecognition {
                    ocr, left: -100, top: -80, evidence: JsonObject::new(),
                    region: Some(CaptureRegion { left: 10, top: 20, width: 80, height: 30 }),
                };
                let query = json!({"granularity":"word", "offset":offset, "limit":2.0});
                ocr_read_page(recognition, query.as_object().unwrap())
            };
            let (words, meta) = page(1);
            assert_eq!(meta["granularity"], "word");
            assert_eq!(meta["totalLines"], 3);
            assert_eq!(meta["totalWords"], 4);
            assert_eq!(meta["nextOffset"], 3);
            assert_eq!(meta["textTruncated"], true);
            assert_eq!(words.len(), 2);
            for (item, index, line, within, x, y) in [(&words[0], 1, 0, 1, 30, 21), (&words[1], 2, 2, 0, 14, 32)] {
                assert_eq!(item["index"], index);
                assert_eq!(item["lineIndex"], line);
                assert_eq!(item["wordIndex"], within);
                assert_eq!(item["frameBounds"]["left"], x);
                assert_eq!(item["frameBounds"]["top"], y);
                assert_eq!(item["bounds"]["left"], x - 100);
                assert_eq!(item["bounds"]["top"], y - 80);
                assert_eq!(item["bounds"]["width"], 12);
            }
            assert_eq!(words[0]["text"], "汉🦀".repeat(256));
            assert_eq!(words[0]["textTruncated"], true);
            assert_eq!(words[1]["text"], "next");
            assert_eq!(words[1]["textTruncated"], false);
            assert!(!serde_json::to_string(&meta).unwrap().contains("汉"));
            let (last, meta) = page(3);
            assert_eq!(last.len(), 1);
            assert_eq!(last[0]["text"], "last");
            assert_eq!(meta["textTruncated"], false);
            assert_eq!(meta["truncated"], false);
            assert!(!meta.contains_key("nextOffset"));
            let (empty, meta) = page(u32::MAX);
            assert!(empty.is_empty());
            assert_eq!(meta["totalWords"], 4);
            assert!(!meta.contains_key("nextOffset"));
        }

        #[test]
        fn ocr_read_empty_default_and_past_end_pages_are_complete_observations() {
            for (count, query, returned, next) in [
                (0, json!({}), 0, None),
                (21, json!({}), 20, Some(20)),
                (21, json!({"offset":20}), 1, None),
                (1, json!({"offset":u32::MAX}), 0, None),
            ] {
                let mut ocr = sample_recognition();
                ocr.lines = vec![OcrLineBox {
                    text: "sample".into(), words: Vec::new(),
                    rect: OcrRect { left: 1, top: 2, width: 10, height: 9 },
                }; count];
                let recognition = WindowRecognition { ocr, region: None, left: 0, top: 0, evidence: JsonObject::new() };
                let (lines, metadata) = ocr_read_page(recognition, query.as_object().unwrap());
                assert_eq!(lines.len(), returned);
                assert_eq!(metadata["totalLines"], count);
                assert_eq!(metadata["limitedTo"], 20);
                assert_eq!(metadata["truncated"], next.is_some());
                assert_eq!(metadata.get("nextOffset").cloned(), next.map(Value::from));
                assert_eq!(metadata["textTruncated"], false);
                assert_eq!(metadata["observationCompleted"], true);
                assert!(!metadata.contains_key("target"));
            }
        }

        #[test]
        fn ocr_read_invalid_region_uses_flat_path_without_capture() {
            let query = json!({"windowHandleHash":"fixture", "region":{"left":0,"top":0,"width":1.5,"height":8}});
            let error = ocr_read_window(query.as_object().unwrap()).unwrap_err();
            assert_eq!(error.code, "validation_failed");
            assert_eq!(error.payload["inputPath"], "$.region.width");
            assert_eq!(error.payload["captureAttempted"], false);
            assert_eq!(error.payload["ocrRecognitionAttempted"], false);
            assert_eq!(error.payload["dispatched"], false);
        }

        #[test]
        fn ocr_dimension_limit_accepts_equal_sides_and_checks_each_axis() {
            validate_ocr_dimensions(80, 80, 80).unwrap();
            for (width, height) in [(81, 1), (1, 81)] {
                let err = validate_ocr_dimensions(width, height, 80).unwrap_err();
                assert_eq!(err.payload["degradedReason"], "ocr_image_dimension_exceeded");
                assert_eq!(err.payload["ocrMaxImageDimension"], 80);
                assert_eq!(err.payload["ocrImageDimensions"], json!({"width": width, "height": height}));
            }
        }

        #[test]
        fn native_oversized_ocr_frame_stops_before_bitmap_allocation() {
            let limit = {
                let _apartment = WinRtApartmentGuard::initialize_mta().unwrap();
                ocr_dimension_limit().unwrap()
            };
            assert!(unsafe {
                windows::Win32::System::LibraryLoader::GetModuleHandleW(windows::core::w!("Windows.Media.Ocr.dll"))
            }.is_ok());
            assert!((1..=1_000_000).contains(&limit));
            let width = limit + 1;
            let err = recognize_rgba_buffer(&vec![0; width as usize * 4], width, 1, None).unwrap_err();
            assert_eq!(err.payload["ocrMaxImageDimension"], limit);
            assert_eq!(err.payload["ocrRecognitionAttempted"], false);
            assert_eq!(err.payload["ocrResultDelivered"], false);
            assert_eq!(err.payload["ocrCleanup"]["registeredPrimitives"], 0);
        }

        #[test]
        fn native_blank_ocr_survives_worker_teardown_and_closes_each_frame() {
            for _ in 0..2 {
                std::thread::spawn(|| {
                    let white = vec![255; 160 * 60 * 4];
                    let (result, cleanup) =
                        recognize_rgba_buffer_with_cleanup(&white, 160, 60, None).unwrap();
                    assert!(!result.language.is_empty());
                    assert!(result.full_text.trim().is_empty());
                    assert_eq!(cleanup["registeredPrimitives"], 2);
                    assert_eq!(cleanup["primitiveAcknowledgements"], 2);
                    assert_eq!(cleanup["apiAcknowledged"], true);
                    assert_eq!(cleanup["resourceReleaseVerified"], false);
                }).join().unwrap();
            }
        }

        #[test]
        fn invalid_frame_never_calls_recognize_async() {
            let err = recognize_rgba_buffer(&[], 1, 1, None).unwrap_err();
            for key in ["ocrRecognitionAttempted", "ocrRecognitionCompleted", "ocrResultDelivered"] {
                assert_eq!(err.payload[key], false);
            }
            assert_eq!(err.payload["ocrCleanup"]["registeredPrimitives"], 0);
        }

        #[test]
        fn original_ocr_error_retains_cleanup_failure_and_session_evidence() {
            let mut original = ProviderError::unavailable("original OCR read failure");
            original.payload.insert("ocrRecognitionAttempted".into(), json!(true));
            original.payload.insert("captureRoute".to_string(), json!("printwindow"));
            original.payload.insert("wgcCleanup".to_string(), json!({
                "apiAcknowledged": true,
                "resourceReleaseVerified": false,
            }));
            original.payload.insert("foregroundPreserved".to_string(), json!(false));
            original.payload.insert("cursorPreserved".to_string(), Value::Null);
            original.payload.insert("backgroundSafe".to_string(), json!(false));
            original.payload.insert("observationStatus".to_string(), json!("unavailable"));
            let expected = original.clone();

            let mut err = complete_with_fake_closes(Err(original), true).unwrap_err();
            assert_eq!(err.code, expected.code);
            assert_eq!(err.message, expected.message);
            for (key, value) in expected.payload {
                assert_eq!(err.payload.get(&key), Some(&value), "{key}");
            }
            assert_eq!(err.payload["ocrRecognitionCompleted"], json!(false));
            assert_eq!(err.payload["ocrResultDelivered"], json!(false));
            let cleanup = &err.payload["ocrCleanup"];
            assert_eq!(cleanup["primitiveAttempts"], json!(2));
            assert_eq!(cleanup["primitiveAcknowledgements"], json!(1));
            assert_eq!(cleanup["apiAcknowledged"], json!(false));
            assert_eq!(cleanup["errors"][0]["resource"], json!("SoftwareBitmap.Close"));
            assert_eq!(cleanup["errors"][0]["hresult"], json!("0x80004005"));
            assert_eq!(cleanup["resourceReleaseVerified"], json!(false));

            attach_ocr_session_observation(
                &mut err.payload,
                SessionObservation {
                    foreground_preserved: Some(true),
                    cursor_preserved: Some(true),
                },
                true,
            );
            assert_eq!(err.payload["foregroundPreserved"], json!(false));
            assert_eq!(err.payload["cursorPreserved"], Value::Null);
            assert_eq!(err.payload["backgroundSafe"], json!(false));
        }

        #[test]
        fn completed_recognition_with_rejected_close_is_not_delivered() {
            let err = complete_with_fake_closes(Ok(sample_recognition()), true).unwrap_err();
            assert_eq!(err.code, "provider_unavailable");
            assert_eq!(err.payload["ocrRecognitionAttempted"], true);
            assert_eq!(err.payload["ocrRecognitionCompleted"], json!(true));
            assert_eq!(err.payload["ocrResultDelivered"], json!(false));
            assert_eq!(err.payload["observationCompleted"], json!(false));
            assert_eq!(err.payload["observationStatus"], json!("unavailable"));
            assert_eq!(err.payload["degradedReason"], json!("ocr_native_cleanup_failed"));
            assert_eq!(err.payload["ocrCleanup"]["apiAcknowledged"], json!(false));
            assert_eq!(err.payload["ocrCleanup"]["resourceReleaseVerified"], json!(false));
            assert!(!err.payload.contains_key("target"));
            assert!(!err.payload.contains_key("captureOutputDelivered"));
        }

        #[test]
        fn missing_bitmap_close_withholds_completed_recognition() {
            let cleanup = NativeCleanupLog::default();
            cleanup.register("SoftwareBitmap.Close");
            let err = complete_ocr_recognition(Ok(sample_recognition()), cleanup.snapshot()).unwrap_err();
            assert_eq!(err.payload["ocrRecognitionCompleted"], json!(true));
            assert_eq!(err.payload["ocrResultDelivered"], json!(false));
            assert_eq!(err.payload["ocrCleanup"]["pendingPrimitives"], json!(["SoftwareBitmap.Close"]));
            assert_eq!(err.payload["ocrCleanup"]["observationComplete"], json!(false));
            assert_eq!(err.payload["ocrCleanup"]["apiAcknowledged"], json!(null));
        }

        #[test]
        fn acknowledged_cleanup_delivers_recognition_without_verifying_release() {
            let (recognition, cleanup) =
                complete_with_fake_closes(Ok(sample_recognition()), false).unwrap();
            assert_eq!(recognition, sample_recognition());
            assert_eq!(cleanup["registeredPrimitives"], json!(2));
            assert_eq!(cleanup["pendingPrimitives"], json!([]));
            assert_eq!(cleanup["primitiveAttempts"], json!(2));
            assert_eq!(cleanup["primitiveAcknowledgements"], json!(2));
            assert_eq!(cleanup["apiAcknowledged"], json!(true));
            assert_eq!(cleanup["observationComplete"], json!(true));
            assert_eq!(cleanup["resourceReleaseVerified"], json!(false));
            assert_eq!(cleanup["verificationScope"], json!("native_cleanup_api_acknowledgements"));
            assert_eq!(cleanup["errors"], json!([]));

            let mut payload = JsonObject::new();
            let wgc_cleanup = json!({"apiAcknowledged": null, "resourceReleaseVerified": false});
            payload.insert("wgcCleanup".to_string(), wgc_cleanup.clone());
            payload.insert("foregroundPreserved".to_string(), Value::Null);
            attach_ocr_recognition_evidence(&mut payload, &cleanup);
            assert_eq!(payload["ocrCleanup"], Value::Object(cleanup));
            assert_eq!(payload["ocrRecognitionAttempted"], true);
            assert_eq!(payload["ocrRecognitionCompleted"], json!(true));
            assert_eq!(payload["ocrResultDelivered"], json!(true));
            assert_eq!(payload["wgcCleanup"], wgc_cleanup);

            attach_ocr_session_observation(
                &mut payload,
                SessionObservation {
                    foreground_preserved: Some(true),
                    cursor_preserved: Some(true),
                },
                true,
            );
            assert_eq!(payload["foregroundPreserved"], Value::Null);
            assert_eq!(payload["cursorPreserved"], json!(true));
            assert_eq!(payload["backgroundSafe"], json!(false));
        }

        #[test]
        fn ocr_query_rejects_invalid_selectors_and_options_before_capture_or_wake() {
            for (query, expected_path, expected_reason) in [
                (
                    json!({"windowHandleHash":"fixture", "text":"Save", "minimizedStrategy":"background_wake",
                        "region":{"left":0, "top":0, "width":2.5, "height":1}}),
                    "$.query.region.width",
                    "ocr_region_invalid",
                ),
                (
                    json!({ "windowHandleHash": 123, "text": "Save" }),
                    "$.query.windowHandleHash",
                    "ocr_query_window_handle_hash_invalid",
                ),
                (
                    json!({ "windowHandleHash": "   ", "text": "Save" }),
                    "$.query.windowHandleHash",
                    "ocr_query_window_handle_hash_invalid",
                ),
                (
                    json!({ "windowHandleHash": "not-a-window", "text": 123, "name": "Save" }),
                    "$.query.text",
                    "ocr_query_text_invalid",
                ),
                (
                    json!({ "windowHandleHash": "not-a-window", "text": "   ", "name": "Save" }),
                    "$.query.text",
                    "ocr_query_text_invalid",
                ),
                (
                    json!({ "windowHandleHash": "not-a-window", "text": "Save", "name": 123 }),
                    "$.query.name",
                    "ocr_query_text_invalid",
                ),
                (
                    json!({ "windowHandleHash": "not-a-window", "name": "" }),
                    "$.query.name",
                    "ocr_query_text_invalid",
                ),
                (
                    json!({ "windowHandleHash": "not-a-window", "text": "Save", "language": 1 }),
                    "$.query.language",
                    "ocr_query_language_invalid",
                ),
                (
                    json!({ "windowHandleHash": "not-a-window", "text": "Save", "language": "  " }),
                    "$.query.language",
                    "ocr_query_language_invalid",
                ),
                (
                    json!({ "windowHandleHash": "not-a-window", "text": "Save", "matchMode": "regex" }),
                    "$.query.matchMode",
                    "ocr_query_match_mode_invalid",
                ),
                (
                    json!({ "windowHandleHash": "not-a-window", "text": "Save", "matchMode": 123 }),
                    "$.query.matchMode",
                    "ocr_query_match_mode_invalid",
                ),
                (
                    json!({ "windowHandleHash": "not-a-window", "text": "Save", "caseSensitive": "true" }),
                    "$.query.caseSensitive",
                    "ocr_query_case_sensitive_invalid",
                ),
                (
                    json!({ "windowHandleHash": "not-a-window", "text": "Save", "occurrence": -1 }),
                    "$.query.occurrence",
                    "ocr_query_occurrence_invalid",
                ),
                (
                    json!({ "windowHandleHash": "not-a-window", "text": "Save", "occurrence": 1.5 }),
                    "$.query.occurrence",
                    "ocr_query_occurrence_invalid",
                ),
                (
                    json!({ "windowHandleHash": "not-a-window", "text": "Save", "occurrence": "1" }),
                    "$.query.occurrence",
                    "ocr_query_occurrence_invalid",
                ),
            ] {
                let err = ocr_find_in_window(query.as_object().unwrap()).unwrap_err();
                assert_eq!(err.code, "validation_failed", "{query}: {err:?}");
                assert_eq!(err.payload["inputPath"], json!(expected_path), "{query}");
                assert_eq!(err.payload["degradedReason"], json!(expected_reason), "{query}");
                assert_eq!(err.payload["route"], json!("winrt-ocr"), "{query}");
                assert_eq!(err.payload["captureRoute"], json!("none"), "{query}");
                for flag in [
                    "captureAttempted",
                    "captureProduced",
                    "minimizedWakeAttempted",
                    "minimizedWakeApplied",
                    "ocrRecognitionAttempted",
                    "ocrRecognitionCompleted",
                    "ocrResultDelivered",
                    "observationCompleted",
                    "dispatched",
                    "verified",
                ] {
                    assert_eq!(err.payload[flag], json!(false), "{query}/{flag}");
                }
                assert_eq!(err.payload["observationStatus"], json!("unavailable"));
            }

            // Integral JSON float occurrence (e.g. 1.0) passes validation and reaches window lookup.
            let integral_float = ocr_find_in_window(
                json!({
                    "windowHandleHash": "not-a-window",
                    "text": "Save",
                    "matchMode": "Exact",
                    "caseSensitive": true,
                    "occurrence": 1.0,
                })
                .as_object()
                .unwrap(),
            )
            .unwrap_err();
            assert_eq!(integral_float.code, "target_not_found");
            assert_eq!(integral_float.payload["ocrRecognitionAttempted"], false);
            assert!(!integral_float.payload.contains_key("ocrCleanup"));
        }
    }
}

#[cfg(windows)]
pub use imp::{ocr_find_in_window, recognize_rgba_buffer};
#[cfg(windows)]
pub(crate) use imp::{ocr_find_with_target, ocr_read_window};

#[cfg(not(windows))]
pub(crate) fn ocr_read_window(
    _query: &JsonObject,
) -> Result<(Vec<serde_json::Value>, JsonObject), crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "WinRT OCR provider is only available on Windows.",
    ))
}

#[cfg(not(windows))]
pub fn ocr_find_in_window(
    _query: &JsonObject,
) -> Result<JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "WinRT OCR provider is only available on Windows.",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba_to_bgra_swaps_red_and_blue_preserving_alpha() {
        let rgba = [10u8, 20, 30, 128, 255, 0, 64, 255];
        assert_eq!(rgba_to_bgra(&rgba), vec![30, 20, 10, 128, 64, 0, 255, 255]);
    }

    #[test]
    fn ocr_occurrences_keep_distinct_positions_and_compact_line_fallback() {
        let single = |text: &str, top| {
            let rect = OcrRect { left: 5, top, width: 60, height: 24 };
            OcrLineBox {
                text: text.to_string(), rect,
                words: vec![OcrWordBox { text: text.to_string(), rect }],
            }
        };
        let sample = OcrFrameResult {
            language: "zh-Hans-CN".to_string(),
            full_text: "Save\nSave\n确 定".to_string(),
            lines: vec![single("Save", 10), single("Save", 50), single("确 定", 90)],
        };
        for (text, mode) in [("save", OcrMatchMode::Exact), ("AV", OcrMatchMode::Contains)] {
            let found = find_ocr_matches(&sample, text, mode, false);
            assert_eq!(found.len(), 2);
            assert_eq!((found[0].rect.top, found[1].rect.top), (10, 50));
            assert!(found.iter().all(|item| item.granularity == "word"));
        }
        let compact = find_ocr_matches(&sample, "确定", OcrMatchMode::Exact, true);
        assert_eq!(compact.len(), 1);
        assert_eq!(compact[0].granularity, "line");
    }

    #[test]
    fn find_ocr_matches_ranks_exact_word_before_line_and_substring() {
        let sample = OcrFrameResult {
            language: "en-US".to_string(),
            full_text: "Save Draft\nSave".to_string(),
            lines: vec![
                OcrLineBox {
                    text: "Save Draft".to_string(),
                    rect: OcrRect {
                        left: 10,
                        top: 10,
                        width: 100,
                        height: 20,
                    },
                    words: vec![
                        OcrWordBox {
                            text: "Save".to_string(),
                            rect: OcrRect {
                                left: 10,
                                top: 10,
                                width: 40,
                                height: 20,
                            },
                        },
                        OcrWordBox {
                            text: "Draft".to_string(),
                            rect: OcrRect {
                                left: 55,
                                top: 10,
                                width: 55,
                                height: 20,
                            },
                        },
                    ],
                },
            ],
        };

        let matches = find_ocr_matches(&sample, "save", OcrMatchMode::Contains, false);
        assert_eq!(matches.len(), 2);
        assert_eq!(matches[0].granularity, "word");
        assert_eq!(matches[0].rect.width, 40);
        assert_eq!(matches[1].granularity, "line");

        let exact_only = find_ocr_matches(&sample, "Save", OcrMatchMode::Exact, true);
        assert_eq!(exact_only.len(), 1);
        assert_eq!(exact_only[0].granularity, "word");

        // CJK WinRT OCR space-separated output ("确 定" / "H ELLO") matches cleanly.
        let cjk = OcrFrameResult {
            language: "zh-Hans-CN".to_string(),
            full_text: "确 定\nH ELLO".to_string(),
            lines: vec![
                OcrLineBox {
                    text: "确 定".to_string(),
                    rect: OcrRect {
                        left: 10,
                        top: 10,
                        width: 60,
                        height: 24,
                    },
                    words: vec![],
                },
                OcrLineBox {
                    text: "H ELLO".to_string(),
                    rect: OcrRect {
                        left: 10,
                        top: 40,
                        width: 80,
                        height: 24,
                    },
                    words: vec![],
                },
            ],
        };
        assert_eq!(
            find_ocr_matches(&cjk, "确定", OcrMatchMode::Exact, false).len(),
            1
        );
        assert_eq!(
            find_ocr_matches(&cjk, "HELLO", OcrMatchMode::Contains, false).len(),
            1
        );
    }

    #[cfg(windows)]
    #[test]
    fn winrt_ocr_initializes_and_recognizes_blank_and_drawn_window_text() {
        // Verify WinRT OCR initializes cleanly on an empty white RGBA image without crashing.
        let white = vec![255u8; 160 * 60 * 4];
        let blank = recognize_rgba_buffer(&white, 160, 60, None).unwrap();
        assert!(!blank.language.is_empty());
        assert!(blank.full_text.trim().is_empty());

        // Render clear text into a real non-activated background Win32 window and run live OCR!
        use std::sync::{Arc, mpsc};
        use std::thread;
        use std::time::Duration;
        use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
        use windows::Win32::Graphics::Gdi::{
            BeginPaint, CreateFontW, DT_CENTER, DT_SINGLELINE, DT_VCENTER, DeleteObject, DrawTextW,
            EndPaint, FONT_CHARSET, FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION, FONT_QUALITY,
            FillRect, GdiFlush, GetStockObject, HBRUSH, HGDIOBJ, InvalidateRect, PAINTSTRUCT,
            SelectObject, SetBkColor, SetTextColor, UpdateWindow, WHITE_BRUSH,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
            HWND_BOTTOM, MSG, PM_REMOVE, PeekMessageW, RegisterClassW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
            SWP_NOMOVE, SWP_NOSIZE, SetWindowPos, ShowWindow, TranslateMessage, WM_PAINT,
            WNDCLASSW, WS_EX_NOACTIVATE, WS_OVERLAPPEDWINDOW,
        };
        use windows::core::PCWSTR;

        struct TestWindow(HWND);
        impl Drop for TestWindow {
            fn drop(&mut self) {
                let _ = unsafe { DestroyWindow(self.0) };
            }
        }

        struct TestResources {
            stop: Arc<std::sync::atomic::AtomicBool>,
            worker: Option<thread::JoinHandle<()>>,
        }
        impl Drop for TestResources {
            fn drop(&mut self) {
                self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
                if let Some(worker) = self.worker.take() {
                    let _ = worker.join();
                }
            }
        }

        thread_local! {
            static LABEL_PAINTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }

        unsafe extern "system" fn ocr_wnd_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            if msg == WM_PAINT {
                let mut ps = PAINTSTRUCT::default();
                let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
                let mut rc = RECT::default();
                let sized = unsafe { GetClientRect(hwnd, &mut rc) }.is_ok();
                let brush = HBRUSH(unsafe { GetStockObject(WHITE_BRUSH) }.0);
                let filled = unsafe { FillRect(hdc, &rc, brush) } != 0;
                // Physical pixels: keep the successful 60px raster independent of
                // the process default changed by earlier DPI tests.
                let font_name: Vec<u16> = "Consolas\0".encode_utf16().collect();
                let font = unsafe {
                    CreateFontW(
                        60,
                        0,
                        0,
                        0,
                        700,
                        0,
                        0,
                        0,
                        FONT_CHARSET(0),
                        FONT_OUTPUT_PRECISION(0),
                        FONT_CLIP_PRECISION(0),
                        FONT_QUALITY(0),
                        0,
                        PCWSTR(font_name.as_ptr()),
                    )
                };
                if font.is_invalid() {
                    let _ = unsafe { EndPaint(hwnd, &ps) };
                    LABEL_PAINTED.set(false);
                    return LRESULT(0);
                }
                let prev = unsafe { SelectObject(hdc, HGDIOBJ(font.0)) };
                if prev.is_invalid() {
                    let _ = unsafe { DeleteObject(HGDIOBJ(font.0)) };
                    let _ = unsafe { EndPaint(hwnd, &ps) };
                    LABEL_PAINTED.set(false);
                    return LRESULT(0);
                }
                let _ = unsafe { SetTextColor(hdc, COLORREF(0x0000_0000)) };
                let _ = unsafe { SetBkColor(hdc, COLORREF(0x00FF_FFFF)) };
                let mut label: Vec<u16> = "HELLO".encode_utf16().collect();
                let height = unsafe {
                    DrawTextW(hdc, &mut label, &mut rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE)
                };
                let _ = unsafe { SelectObject(hdc, prev) };
                let _ = unsafe { DeleteObject(HGDIOBJ(font.0)) };
                let ended = unsafe { EndPaint(hwnd, &ps) }.as_bool();
                LABEL_PAINTED.set(sized && filled && height > 0 && ended);
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        let (tx, rx) = mpsc::channel::<Result<isize, String>>();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            let rendered = crate::providers::dpi::with_per_monitor_v2_observed(|| {
                let class_name: Vec<u16> = format!("WcmOcrTestWnd_{}\0", std::process::id())
                    .encode_utf16()
                    .collect();
                let title: Vec<u16> = "WCM OCR Test\0".encode_utf16().collect();
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(ocr_wnd_proc),
                    hbrBackground: HBRUSH(unsafe { GetStockObject(WHITE_BRUSH) }.0),
                    lpszClassName: PCWSTR(class_name.as_ptr()),
                    ..Default::default()
                };
                let _ = unsafe { RegisterClassW(&wc) };
                let Ok(hwnd) = (unsafe {
                    CreateWindowExW(
                        WS_EX_NOACTIVATE,
                        PCWSTR(class_name.as_ptr()),
                        PCWSTR(title.as_ptr()),
                        WS_OVERLAPPEDWINDOW,
                        80,
                        80,
                        360,
                        160,
                        None,
                        None,
                        None,
                        None,
                    )
                }) else {
                    let _ = tx.send(Err("OCR fixture window creation failed".into()));
                    return;
                };
                let _window_guard = TestWindow(hwnd);
                let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
                let _ = unsafe {
                    SetWindowPos(
                        hwnd,
                        Some(HWND_BOTTOM),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    )
                };
                // Require a fresh synchronous WM_PAINT and compositor flush before WGC starts.
                LABEL_PAINTED.set(false);
                if !unsafe { InvalidateRect(Some(hwnd), None, false) }.as_bool()
                    || !unsafe { UpdateWindow(hwnd) }.as_bool()
                    || !LABEL_PAINTED.get()
                    || !unsafe { GdiFlush() }.as_bool()
                {
                    let _ = tx.send(Err("OCR fixture label paint or GDI flush failed".into()));
                    return;
                }
                if let Err(err) = unsafe { windows::Win32::Graphics::Dwm::DwmFlush() } {
                    let _ = tx.send(Err(format!("OCR fixture DwmFlush failed: {err}")));
                    return;
                }
                let _ = tx.send(Ok(hwnd.0 as isize));
                let mut msg = MSG::default();
                while !stop_bg.load(std::sync::atomic::Ordering::Relaxed) {
                    while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                        let _ = unsafe { TranslateMessage(&msg) };
                        unsafe { DispatchMessageW(&msg) };
                    }
                    thread::sleep(Duration::from_millis(5));
                }
            });
            assert_eq!(rendered, Some(((), true)), "OCR fixture DPI scope failed");
        });
        let mut resources = TestResources { stop, worker: Some(handle) };

        let raw = rx.recv_timeout(Duration::from_secs(3)).unwrap().unwrap();
        assert_ne!(raw, 0);
        let hwnd = HWND(raw as *mut std::ffi::c_void);
        let hash = crate::providers::window::hash_handle_from_hwnd(hwnd);

        let mut q = JsonObject::new();
        q.insert("windowHandleHash".to_string(), serde_json::json!(hash));
        q.insert("text".to_string(), serde_json::json!("HELLO"));
        let before = crate::providers::window::SessionSnapshot::capture();
        let result = ocr_find_in_window(&q);
        let after = crate::providers::window::SessionSnapshot::capture();
        let (payload, error) = match &result {
            Ok(found) => (found, None),
            Err(error) => (&error.payload, Some(error.code.as_str())),
        };
        println!("live-ocr-bounds-evidence={}", serde_json::json!({
            "errorCode": error,
            "frameBounds": payload.get("target").and_then(|target| target.get("frameBounds")),
            "bounds": payload.get("target").and_then(|target| target.get("bounds")),
            "ocrRecognitionCompleted": payload.get("ocrRecognitionCompleted"),
            "ocrResultDelivered": payload.get("ocrResultDelivered"),
            "captureRoute": payload.get("captureRoute"),
            "windowMinimizedBefore": payload.get("windowMinimizedBefore"),
            "windowMinimizedAfter": payload.get("windowMinimizedAfter"),
            "windowStateChanged": payload.get("windowStateChanged"),
            "dispatched": payload.get("dispatched"),
            "visualChangeObserved": payload.get("visualChangeObserved"),
            "verified": payload.get("verified"),
            "foregroundPreserved": payload.get("foregroundPreserved"),
            "cursorPreserved": payload.get("cursorPreserved"),
            "backgroundSafe": payload.get("backgroundSafe"),
            "foregroundBefore": before.foreground, "foregroundAfter": after.foreground,
            "cursorBefore": before.cursor, "cursorAfter": after.cursor,
            "strictSessionAcceptancePerformed": false, "realApplicationAcceptancePerformed": false,
        }));
        let found = result.unwrap_or_else(|error| {
            // Only this self-owned fixture may disclose recognized text for a failed
            // assertion. Production not-found payloads must remain text-free.
            let mut diagnostic_query = q.clone();
            diagnostic_query.remove("text");
            let diagnostic = ocr_read_window(&diagnostic_query);
            panic!("OCR fixture query failed: {error:?}; independent fixture read={diagnostic:?}");
        });
        assert_eq!(found.get("ok"), Some(&serde_json::json!(true)));
        assert_eq!(found.get("route"), Some(&serde_json::json!("winrt-ocr")));
        assert_eq!(found["dispatched"], false);
        assert_eq!(found["visualChangeObserved"], serde_json::Value::Null);
        assert_eq!(found["verified"], false);
        assert_eq!(found.get("backgroundSafe"), Some(&serde_json::json!(true)), "{found:?}");
        let bounds = found["target"]["bounds"].as_object().unwrap();
        assert!(bounds["width"].as_i64().unwrap_or(0) > 10);
        assert!(bounds["height"].as_i64().unwrap_or(0) > 10);

        // Recognize the same centered label without the window edges. The OCR box
        // may move a few pixels, but it must still use the original coordinate spaces.
        let size = &found["captureFrameDimensions"];
        q.insert("region".into(), serde_json::json!({
            "left": 32, "top": 28,
            "width": size["width"].as_u64().unwrap() - 64,
            "height": size["height"].as_u64().unwrap() - 40,
        }));
        let cropped = ocr_find_in_window(&q).unwrap();
        assert_eq!(cropped["ocrRegion"], q["region"]);
        assert_eq!(cropped["target"]["ocrRegion"], q["region"]);
        assert_eq!(cropped["captureFrameDimensions"], *size);
        assert_eq!(cropped["captureFrameByteCount"], found["captureFrameByteCount"]);
        for space in ["frameBounds", "bounds"] {
            for axis in ["left", "top"] {
                let full = found["target"][space][axis].as_i64().unwrap();
                let part = cropped["target"][space][axis].as_i64().unwrap();
                assert!(full.abs_diff(part) < 12, "{space}.{axis}: {full} vs {part}");
            }
        }

        q.remove("text");
        let (lines, metadata) = ocr_read_window(&q).unwrap();
        assert!(lines.iter().any(|line| line["text"].as_str().unwrap().to_ascii_uppercase().contains("HELLO")));
        assert_eq!(metadata["ocrRegion"], q["region"]);
        assert_eq!(metadata["captureFrameDimensions"], *size);
        assert_eq!(metadata["minimizedStrategy"], "report_only");
        assert_eq!(metadata["ocrResultDelivered"], true);
        assert!(metadata["ocrCleanup"].is_object());
        for key in ["captureCursorRequested", "minimizedWakeAttempted", "dispatched", "verified"] {
            assert_eq!(metadata[key], false, "{key}");
        }
        assert!(!metadata.contains_key("target"));
        assert!(!serde_json::to_string(&metadata).unwrap().to_ascii_uppercase().contains("HELLO"));

        resources.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        resources.worker.take().unwrap().join().unwrap();
    }
}
