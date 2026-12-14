use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::Serialize;
use serde_json::Value;
use wcm_core::providers::vision::decode_png_bytes;

use crate::fixture_window::{INITIAL_MARKER_RGBA, INVOKED_MARKER_RGBA};

const MIN_MARKER_PIXELS: u64 = 64;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FixturePixels {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) initial_marker_pixels: u64,
    pub(crate) invoked_marker_pixels: u64,
    #[serde(skip)]
    rgba: Vec<u8>,
}

impl FixturePixels {
    pub(crate) fn initial_marker_observed(&self) -> bool {
        self.initial_marker_pixels >= MIN_MARKER_PIXELS
            && self.invoked_marker_pixels < MIN_MARKER_PIXELS
    }

    pub(crate) fn compare(
        &self, after: &Self, before_route: &str, after_route: &str,
    ) -> (Option<bool>, bool, Option<&'static str>) {
        if before_route != after_route {
            return (None, false, Some("capture_route_changed"));
        }
        if (self.width, self.height) != (after.width, after.height) {
            return (None, false, Some("frame_dimensions_changed"));
        }
        let mut changed = false;
        let mut transitioned = 0;
        let before_pixels = self.rgba.as_chunks::<4>().0;
        let after_pixels = after.rgba.as_chunks::<4>().0;
        for (old, new) in before_pixels.iter().zip(after_pixels) {
            changed |= old[..3] != new[..3];
            if *old == INITIAL_MARKER_RGBA && *new == INVOKED_MARKER_RGBA {
                transitioned += 1;
            }
        }
        let expected = self.initial_marker_observed()
            && transitioned >= MIN_MARKER_PIXELS
            && after.initial_marker_pixels < MIN_MARKER_PIXELS;
        (Some(changed), expected, None)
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
        rgba: frame.rgba,
    };
    for pixel in pixels.rgba.as_chunks::<4>().0 {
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
        encode_image(width, height, &pixel.repeat((width * height) as usize))
    }

    fn encode_image(width: u32, height: u32, rgba: &[u8]) -> String {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(rgba).unwrap();
        writer.finish().unwrap();
        STANDARD.encode(bytes)
    }

    #[test]
    fn fixture_pixels_verify_marker_transition_not_an_unchanged_or_unrelated_frame() {
        let initial = decode_fixture_pixels(&image(8, 8, INITIAL_MARKER_RGBA)).unwrap();
        let invoked = decode_fixture_pixels(&image(8, 8, INVOKED_MARKER_RGBA)).unwrap();
        let unrelated = decode_fixture_pixels(&image(8, 8, [255; 4])).unwrap();
        let alpha_only = decode_fixture_pixels(&image(8, 8, [255, 255, 255, 128])).unwrap();
        let resized = decode_fixture_pixels(&image(8, 9, INVOKED_MARKER_RGBA)).unwrap();
        assert_eq!(initial.initial_marker_pixels, 64);
        assert_eq!(invoked.invoked_marker_pixels, 64);
        for route in ["wgc-d3d11", "print-window"] {
            assert_eq!(initial.compare(&invoked, route, route), (Some(true), true, None));
            assert_eq!(initial.compare(&initial, route, route), (Some(false), false, None));
            assert_eq!(initial.compare(&unrelated, route, route), (Some(true), false, None));
            assert_eq!(unrelated.compare(&alpha_only, route, route), (Some(false), false, None));
            assert_eq!(initial.compare(&resized, route, route), (None, false, Some("frame_dimensions_changed")));
        }
        assert!(!unrelated.initial_marker_observed());
        assert!(serde_json::to_value(&initial).unwrap().get("rgba").is_none());
    }

    #[test]
    fn fixture_rejects_an_apparent_marker_transition_across_capture_routes() {
        let initial = decode_fixture_pixels(&image(8, 8, INITIAL_MARKER_RGBA)).unwrap();
        let invoked = decode_fixture_pixels(&image(8, 8, INVOKED_MARKER_RGBA)).unwrap();
        for (before, after) in [("wgc-d3d11", "print-window"), ("print-window", "wgc-d3d11")] {
            assert_eq!(initial.compare(&invoked, before, after), (None, false, Some("capture_route_changed")));
        }
    }

    #[test]
    fn marker_must_change_at_the_original_coordinates() {
        let split = |first: [u8; 4], second: [u8; 4]| {
            let bytes = [first.repeat(64), second.repeat(64)].concat();
            decode_fixture_pixels(&encode_image(8, 16, &bytes)).unwrap()
        };
        let before = split(INITIAL_MARKER_RGBA, [255; 4]);
        let moved = split([255; 4], INVOKED_MARKER_RGBA);
        let partial = split(INVOKED_MARKER_RGBA, INITIAL_MARKER_RGBA);
        let route = "wgc-d3d11";
        assert_eq!(before.compare(&moved, route, route), (Some(true), false, None));
        assert_eq!(before.compare(&partial, route, route), (Some(true), false, None));
        assert_eq!(
            before.compare(&split(INVOKED_MARKER_RGBA, [255; 4]), route, route),
            (Some(true), true, None)
        );
    }

    #[test]
    fn fixture_pixel_failures_retain_base64_and_png_stages() {
        assert!(decode_fixture_pixels("not base64").is_err_and(|error| error.contains("Base64")));
        assert!(
            decode_fixture_pixels(&STANDARD.encode(b"not PNG"))
                .is_err_and(|error| error.contains("decode fixture PNG"))
        );
    }
}
