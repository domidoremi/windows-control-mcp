//! Background-safe visual template matching and frame-difference engine over
//! in-memory RGBA frames captured via WGC + D3D11 or `PrintWindow(PW_RENDERFULLCONTENT)`.

use std::io::Cursor;
use std::path::Path;
use std::time::Instant;

use base64::Engine as _;
use serde_json::{Value, json};

use crate::providers::{ProviderError, bounds_object};
use crate::result::trace_id;
use crate::types::JsonObject;

const MAX_TEMPLATE_FILE_BYTES: u64 = 16 * 1024 * 1024;
pub(crate) const MAX_PNG_DECODED_PLANE_BYTES: usize = 64 * 1024 * 1024;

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
pub fn decode_template_from_query(query: &JsonObject) -> Result<DecodedRgba, ProviderError> {
    if let Some(b64_raw) = query.get("templateBase64").and_then(Value::as_str) {
        let trimmed = b64_raw.trim();
        if trimmed.is_empty() {
            return Err(validation_error("query.templateBase64 must not be empty."));
        }
        let payload = trimmed
            .strip_prefix("data:image/png;base64,")
            .unwrap_or(trimmed);
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(payload)
            .map_err(|err| validation_error(format!("Invalid base64 in templateBase64: {err}")))?;
        return decode_png_bytes(&bytes);
    }

    if let Some(path_str) = query.get("templatePath").and_then(Value::as_str) {
        let trimmed = path_str.trim();
        if trimmed.is_empty() {
            return Err(validation_error("query.templatePath must not be empty."));
        }
        let path = Path::new(trimmed);
        let meta = std::fs::metadata(path).map_err(|err| {
            validation_error(format!("Unable to read templatePath metadata: {err}"))
        })?;
        if meta.len() > MAX_TEMPLATE_FILE_BYTES {
            return Err(validation_error(format!(
                "Template file exceeds maximum size ({MAX_TEMPLATE_FILE_BYTES} bytes)."
            )));
        }
        let bytes = std::fs::read(path)
            .map_err(|err| validation_error(format!("Unable to read templatePath: {err}")))?;
        return decode_png_bytes(&bytes);
    }

    Err(validation_error(
        "Image query requires either query.templateBase64 or query.templatePath.",
    ))
}

/// Coarse-to-fine normalized absolute-difference template matching over RGBA8 buffers.
///
/// Template pixels with `alpha < 128` are treated as transparent mask pixels and skipped.
/// Returns the highest-scoring match whose similarity score (`0.0..=1.0`) is `>= min_score`.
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
) -> Option<TemplateMatch> {
    if frame_w == 0 || frame_h == 0 || tpl_w == 0 || tpl_h == 0 {
        return None;
    }
    if tpl_w > frame_w || tpl_h > frame_h {
        return None;
    }
    let frame_needed = (frame_w as usize).saturating_mul(frame_h as usize).saturating_mul(4);
    let tpl_needed = (tpl_w as usize).saturating_mul(tpl_h as usize).saturating_mul(4);
    if frame_rgba.len() < frame_needed || tpl_rgba.len() < tpl_needed {
        return None;
    }

    let (rx, ry, rw, rh) = match region {
        Some((x, y, w, h)) => {
            let x0 = x.min(frame_w);
            let y0 = y.min(frame_h);
            let x1 = x0.saturating_add(w).min(frame_w);
            let y1 = y0.saturating_add(h).min(frame_h);
            (x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0))
        }
        None => (0, 0, frame_w, frame_h),
    };

    if rw < tpl_w || rh < tpl_h {
        return None;
    }

    let max_x = rx + rw - tpl_w;
    let max_y = ry + rh - tpl_h;

    let min_dim = tpl_w.min(tpl_h);
    let search_step: u32 = if min_dim >= 24 {
        4
    } else if min_dim >= 12 {
        2
    } else {
        1
    };
    let coarse_pixel_step: u32 = if min_dim >= 24 { 2 } else { 1 };

    let mut exact_samples: Vec<(u32, u32, u8, u8, u8)> = Vec::new();
    let mut coarse_samples: Vec<(u32, u32, u8, u8, u8)> = Vec::new();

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
            if tx % coarse_pixel_step == 0 && ty % coarse_pixel_step == 0 {
                coarse_samples.push((tx, ty, r, g, b));
            }
        }
    }

    if exact_samples.is_empty() {
        return None;
    }
    if coarse_samples.is_empty() {
        coarse_samples.push(exact_samples[0]);
    }

    let eval_samples = |ox: u32,
                        oy: u32,
                        samples: &[(u32, u32, u8, u8, u8)],
                        max_allowed_err: u64|
     -> Option<f64> {
        let mut total_err: u64 = 0;
        let fw = frame_w as usize;
        for &(tx, ty, tr, tg, tb) in samples {
            let fx = (ox + tx) as usize;
            let fy = (oy + ty) as usize;
            let off = (fy * fw + fx) * 4;
            let dr = (frame_rgba[off] as i32 - tr as i32).unsigned_abs() as u64;
            let dg = (frame_rgba[off + 1] as i32 - tg as i32).unsigned_abs() as u64;
            let db = (frame_rgba[off + 2] as i32 - tb as i32).unsigned_abs() as u64;
            total_err += dr + dg + db;
            if total_err > max_allowed_err {
                return None;
            }
        }
        let max_possible = (samples.len() as u64) * 3 * 255;
        let score = 1.0 - (total_err as f64 / max_possible as f64);
        Some(score)
    };

    let clamp_min_score = min_score.clamp(0.0, 1.0);

    if search_step == 1 {
        let max_possible = (exact_samples.len() as u64) * 3 * 255;
        let mut best: Option<(u32, u32, f64)> = None;
        let mut best_floor = clamp_min_score;

        for oy in ry..=max_y {
            for ox in rx..=max_x {
                let max_err = ((1.0 - best_floor) * max_possible as f64).ceil() as u64;
                if let Some(score) = eval_samples(ox, oy, &exact_samples, max_err)
                    && score >= best_floor
                {
                    best = Some((ox, oy, score));
                    best_floor = score;
                }
            }
        }
        return best.map(|(x, y, score)| TemplateMatch {
            left: x as i32,
            top: y as i32,
            width: tpl_w,
            height: tpl_h,
            score,
        });
    }

    const TOP_K: usize = 8;
    let coarse_floor = (clamp_min_score - 0.15).max(0.0);
    let coarse_max_possible = (coarse_samples.len() as u64) * 3 * 255;
    let coarse_max_err = ((1.0 - coarse_floor) * coarse_max_possible as f64).ceil() as u64;
    let mut top_candidates: Vec<(u32, u32, f64)> = Vec::with_capacity(TOP_K + 1);

    let mut oy = ry;
    while oy <= max_y {
        let mut ox = rx;
        while ox <= max_x {
            if let Some(score) = eval_samples(ox, oy, &coarse_samples, coarse_max_err) {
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

    for (cx, cy, _) in top_candidates {
        let x0 = cx.saturating_sub(search_step).max(rx);
        let y0 = cy.saturating_sub(search_step).max(ry);
        let x1 = cx.saturating_add(search_step).min(max_x);
        let y1 = cy.saturating_add(search_step).min(max_y);

        for fy in y0..=y1 {
            for fx in x0..=x1 {
                let max_err = ((1.0 - best_floor) * exact_max_possible as f64).ceil() as u64;
                if let Some(score) = eval_samples(fx, fy, &exact_samples, max_err)
                    && score >= best_floor
                {
                    best = Some((fx, fy, score));
                    best_floor = score;
                }
            }
        }
    }

    best.map(|(x, y, score)| TemplateMatch {
        left: x as i32,
        top: y as i32,
        width: tpl_w,
        height: tpl_h,
        score,
    })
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

    let thresh = channel_threshold as u32;
    let mut changed_pixels: u64 = 0;
    let mut total_abs_diff: u64 = 0;
    let mut min_x = u32::MAX;
    let mut min_y = u32::MAX;
    let mut max_x = 0u32;
    let mut max_y = 0u32;

    for idx in 0..max_pixels {
        let off = idx * 4;
        let dr = (a_rgba[off] as i32 - b_rgba[off] as i32).unsigned_abs();
        let dg = (a_rgba[off + 1] as i32 - b_rgba[off + 1] as i32).unsigned_abs();
        let db = (a_rgba[off + 2] as i32 - b_rgba[off + 2] as i32).unsigned_abs();
        total_abs_diff += (dr + dg + db) as u64;
        let max_ch = dr.max(dg).max(db);
        if max_ch >= thresh {
            changed_pixels += 1;
            let x = (idx as u32) % width;
            let y = (idx as u32) / width;
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    }

    let sampled = max_pixels as u64;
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

fn parse_region(query: &JsonObject) -> Option<(u32, u32, u32, u32)> {
    let reg = query.get("region").and_then(Value::as_object)?;
    let left = reg.get("left").and_then(Value::as_u64)? as u32;
    let top = reg.get("top").and_then(Value::as_u64)? as u32;
    let width = reg.get("width").and_then(Value::as_u64)? as u32;
    let height = reg.get("height").and_then(Value::as_u64)? as u32;
    if width == 0 || height == 0 {
        return None;
    }
    Some((left, top, width, height))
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
    let before = crate::providers::window::SessionSnapshot::capture();
    let mut result = image_find_in_window_dispatch(query);
    let observation = crate::providers::window::SessionSnapshot::capture().observation_since(before);
    let payload = match &mut result {
        Ok(payload) => payload,
        Err(err) => {
            err.payload.entry("route".to_string()).or_insert(json!("image-template"));
            err.payload.entry("observationCompleted".to_string()).or_insert(json!(false));
            err.payload.entry("observationStatus".to_string()).or_insert(json!("unavailable"));
            &mut err.payload
        }
    };
    let route_safe = payload.get("backgroundSafe").and_then(Value::as_bool).unwrap_or(true);
    observation.attach(payload, route_safe);
    if let Some(target) = payload.get_mut("target").and_then(Value::as_object_mut) {
        observation.attach(target, route_safe);
    }
    result
}

#[cfg(windows)]
fn image_find_in_window_dispatch(query: &JsonObject) -> Result<JsonObject, ProviderError> {
    let started = Instant::now();
    let Some(window_handle_hash) = query
        .get("windowHandleHash")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    else {
        return Err(validation_error(
            "Image target.resolve requires query.windowHandleHash.",
        ));
    };

    let min_score = query
        .get("minScore")
        .and_then(Value::as_f64)
        .unwrap_or(0.90)
        .clamp(0.1, 1.0);
    let region = parse_region(query);
    let template = decode_template_from_query(query)?;

    let frame = crate::providers::screenshot::capture_window_rgba(window_handle_hash)?;
    let Some(matched) = find_template_in_frame(
        &frame.rgba,
        frame.width,
        frame.height,
        &template.rgba,
        template.width,
        template.height,
        min_score,
        region,
    ) else {
        let mut payload = JsonObject::new();
        payload.insert("ok".to_string(), json!(false));
        payload.insert("code".to_string(), json!("target_not_found"));
        payload.insert("route".to_string(), json!("image-template"));
        frame.attach_capture_evidence(&mut payload);
        payload.insert("observationCompleted".to_string(), json!(true));
        payload.insert("observationStatus".to_string(), json!("not_found"));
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
    frame.attach_capture_evidence(&mut target);

    let mut payload = JsonObject::new();
    payload.insert("ok".to_string(), json!(true));
    payload.insert("target".to_string(), Value::Object(target));
    payload.insert("score".to_string(), json!(matched.score));
    payload.insert("route".to_string(), json!("image-template"));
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
            .expect("template should match");
        assert_eq!(found.left, 53);
        assert_eq!(found.top, 37);
        assert_eq!(found.width, 28);
        assert_eq!(found.height, 24);
        assert!((found.score - 1.0).abs() < 1e-6);

        let outside =
            find_template_in_frame(&frame, 120, 90, &tpl, 28, 24, 0.95, Some((0, 0, 40, 40)));
        assert!(outside.is_none());
    }

    #[test]
    fn template_matching_respects_transparent_mask_pixels() {
        let mut frame = make_solid(40, 40, [10, 10, 10, 255]);
        let mut tpl = make_solid(8, 8, [200, 50, 50, 255]);
        blit(&mut frame, 40, 15, 12, &tpl, 8, 8);
        tpl[0..4].copy_from_slice(&[0, 255, 0, 0]);
        let found = find_template_in_frame(&frame, 40, 40, &tpl, 8, 8, 0.99, None)
            .expect("transparent corner should be ignored");
        assert_eq!((found.left, found.top), (15, 12));
        assert!((found.score - 1.0).abs() < 1e-6);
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
