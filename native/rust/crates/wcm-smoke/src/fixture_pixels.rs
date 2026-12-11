use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::Serialize;
use serde_json::Value;
use wcm_core::providers::vision::decode_png_bytes;

use crate::fixture_window::{INITIAL_MARKER_RGBA, INVOKED_MARKER_RGBA};

const MIN_MARKER_PIXELS: u64 = 64;

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FixturePixels {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) initial_marker_pixels: u64,
    pub(crate) invoked_marker_pixels: u64,
}

impl FixturePixels {
    pub(crate) fn initial_marker_observed(&self) -> bool {
        self.initial_marker_pixels >= MIN_MARKER_PIXELS
            && self.invoked_marker_pixels < MIN_MARKER_PIXELS
    }

    pub(crate) fn expected_transition_to(&self, after: &Self) -> bool {
        self.initial_marker_observed()
            && after.width == self.width
            && after.height == self.height
            && after.invoked_marker_pixels >= MIN_MARKER_PIXELS
            && after.initial_marker_pixels < self.initial_marker_pixels
    }
}

// The caller supplies a string from the bounded MCP response, not an arbitrary file.
pub(crate) fn decode_fixture_pixels(encoded: &str) -> Result<FixturePixels, String> {
    let png = STANDARD
        .decode(encoded)
        .map_err(|error| format!("decode inline fixture PNG Base64: {error}"))?;
    let frame = decode_png_bytes(&png).map_err(|error| {
        format!(
            "decode fixture PNG: {}; evidence={}",
            error.message,
            Value::Object(error.payload)
        )
    })?;
    let mut pixels = FixturePixels {
        width: frame.width,
        height: frame.height,
        initial_marker_pixels: 0,
        invoked_marker_pixels: 0,
    };
    for pixel in frame.rgba.as_chunks::<4>().0 {
        if *pixel == INITIAL_MARKER_RGBA {
            pixels.initial_marker_pixels += 1;
        }
        if *pixel == INVOKED_MARKER_RGBA {
            pixels.invoked_marker_pixels += 1;
        }
    }
    Ok(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(width: u32, height: u32, pixel: [u8; 4]) -> String {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer
            .write_image_data(&pixel.repeat((width * height) as usize))
            .unwrap();
        writer.finish().unwrap();
        STANDARD.encode(bytes)
    }

    #[test]
    fn fixture_pixels_verify_marker_transition_not_an_unchanged_or_unrelated_frame() {
        let initial = decode_fixture_pixels(&image(8, 8, INITIAL_MARKER_RGBA)).unwrap();
        let invoked = decode_fixture_pixels(&image(8, 8, INVOKED_MARKER_RGBA)).unwrap();
        let unrelated = decode_fixture_pixels(&image(8, 8, [255; 4])).unwrap();
        let resized = decode_fixture_pixels(&image(8, 9, INVOKED_MARKER_RGBA)).unwrap();
        assert_eq!(initial.initial_marker_pixels, 64);
        assert_eq!(invoked.invoked_marker_pixels, 64);
        assert!(initial.expected_transition_to(&invoked));
        assert!(!initial.expected_transition_to(&initial));
        assert!(!initial.expected_transition_to(&unrelated));
        assert!(!initial.expected_transition_to(&resized));
        assert!(!unrelated.initial_marker_observed());
    }

    #[test]
    fn fixture_pixel_failures_retain_base64_and_png_stages() {
        assert!(
            decode_fixture_pixels("not base64")
                .unwrap_err()
                .contains("Base64")
        );
        assert!(
            decode_fixture_pixels(&STANDARD.encode(b"not PNG"))
                .unwrap_err()
                .contains("decode fixture PNG")
        );
    }
}
