//! Test-only diagnostics for the existing live capture matrix.

use std::path::Path;

use serde_json::{Value, json};

use crate::providers::ProviderError;
use crate::providers::screenshot::copy_capture_evidence;
use crate::providers::vision::{DecodedRgba, decode_png_bytes};
use crate::providers::window::SessionSnapshot;
use crate::types::JsonObject;

pub(super) fn read_original_png(path: &Path) -> Result<DecodedRgba, ProviderError> {
    let bytes = std::fs::read(path).map_err(|error| {
        ProviderError::unavailable(format!("Read original fixture PNG failed: {error}"))
    })?;
    decode_png_bytes(&bytes)
}

pub(super) fn capture_record(
    result: &Result<JsonObject, ProviderError>,
    image: &Result<DecodedRgba, ProviderError>,
    before: SessionSnapshot,
    after: SessionSnapshot,
    input_ticks: (Option<u32>, Option<u32>),
) -> Value {
    let (source, error) = match result {
        Ok(payload) => (payload, Value::Null),
        Err(error) => (
            &error.payload,
            json!({ "code": error.code, "message": error.message }),
        ),
    };
    let mut capture = JsonObject::new();
    copy_capture_evidence(source, &mut capture);
    for key in [
        "ok",
        "code",
        "route",
        "captureMethod",
        "captureWarning",
        "captureOutputCompleted",
        "width",
        "height",
        "bytes",
        "left",
        "top",
        "allBlackFrame",
        "windowState",
        "verified",
        "wgcBorderDisabled",
        "wgcCursorDisabled",
        "d3dDriver",
    ] {
        if let Some(value) = source.get(key) {
            capture.insert(key.to_string(), value.clone());
        }
    }
    let original_png = match image {
        Ok(image) => {
            let center = (((image.height / 2) * image.width + image.width / 2) * 4) as usize;
            let rgb = &image.rgba[center..center + 3];
            let dimensions_match = source
                .get("width")
                .and_then(Value::as_u64)
                .zip(source.get("height").and_then(Value::as_u64))
                .map(|(width, height)| {
                    width == u64::from(image.width) && height == u64::from(image.height)
                });
            json!({
                "decoded": true, "width": image.width, "height": image.height,
                "rgbaByteCount": image.rgba.len(), "centerRgb": rgb,
                "greenCenterObserved": rgb[1] > 150 && rgb[0] < 80 && rgb[2] < 80,
                "reportedDimensionsMatch": dimensions_match,
            })
        }
        Err(error) => json!({
            "decoded": false, "width": null, "height": null, "rgbaByteCount": null,
            "centerRgb": null, "greenCenterObserved": null, "reportedDimensionsMatch": null,
            "error": { "code": error.code, "message": error.message },
        }),
    };
    let observation = after.observation_since(before);
    json!({
        "resultKind": if result.is_ok() { "returned" } else { "provider_error" },
        "error": error, "capture": capture, "originalPng": original_png,
        "fixtureSessionObservation": {
            "foregroundBefore": before.foreground, "foregroundAfter": after.foreground,
            "cursorBefore": before.cursor, "cursorAfter": after.cursor,
            "foregroundPreserved": observation.foreground_preserved,
            "cursorPreserved": observation.cursor_preserved,
            "lastInputTickBefore": input_ticks.0, "lastInputTickAfter": input_ticks.1,
            "cursorCoordinateUnits": "physical_pixels",
            "cursorSamplingApi": "GetPhysicalCursorPos",
            "cursorSampleDpiAwareness": "per_monitor_v2",
        },
        "verificationScope": "synthetic-win32-capture-metadata-and-center-pixel",
        "strictSessionAcceptancePerformed": false,
        "realApplicationAcceptancePerformed": false,
        "frameFreshnessVerified": false,
    })
}

#[test]
fn capture_fixture_record_keeps_native_and_independent_observations_separate() {
    let before = SessionSnapshot {
        foreground: Some(7),
        cursor: Some((-100, 20)),
    };
    let after = SessionSnapshot {
        foreground: Some(7),
        cursor: Some((-99, 20)),
    };
    let source = json!({
        "ok": true, "route": "wgc-d3d11", "captureReliable": true, "backgroundSafe": true,
        "foregroundPreserved": true, "cursorPreserved": true, "windowStateChanged": false,
        "captureProduced": true, "captureFrameByteCount": 16, "width": 2, "height": 2,
        "verified": false, "inlinePng": "must-not-be-copied", "rgba": [20, 200, 20, 255],
        "path": "must-not-be-copied", "unexpected": "must-not-be-copied",
    });
    let image = Ok(DecodedRgba {
        width: 2,
        height: 2,
        rgba: [20, 200, 20, 255].repeat(4),
    });
    let record = capture_record(
        &Ok(source.as_object().unwrap().clone()),
        &image,
        before,
        after,
        (Some(1), Some(2)),
    );
    assert_eq!(record["capture"]["cursorPreserved"], json!(true));
    assert_eq!(record["capture"]["backgroundSafe"], json!(true));
    assert_eq!(
        record["fixtureSessionObservation"]["cursorPreserved"],
        json!(false)
    );
    assert_eq!(
        record["fixtureSessionObservation"]["foregroundPreserved"],
        json!(true)
    );
    assert_eq!(
        record["fixtureSessionObservation"]["cursorBefore"],
        json!([-100, 20])
    );
    assert_eq!(
        record["fixtureSessionObservation"]["lastInputTickAfter"],
        json!(2)
    );
    assert_eq!(record["originalPng"]["rgbaByteCount"], json!(16));
    assert_eq!(record["originalPng"]["centerRgb"], json!([20, 200, 20]));
    assert_eq!(record["originalPng"]["greenCenterObserved"], json!(true));
    assert_eq!(
        record["originalPng"]["reportedDimensionsMatch"],
        json!(true)
    );
    assert_eq!(record["capture"]["verified"], json!(false));
    for key in ["inlinePng", "rgba", "path", "unexpected"] {
        assert!(record["capture"].get(key).is_none());
    }
    assert_eq!(record["strictSessionAcceptancePerformed"], json!(false));
    assert_eq!(record["realApplicationAcceptancePerformed"], json!(false));
    assert_eq!(record["frameFreshnessVerified"], json!(false));
}

#[test]
fn capture_fixture_record_retains_failure_after_wake_and_missing_samples() {
    let payload = json!({
        "route": "printwindow", "captureReliable": false, "backgroundSafe": false,
        "captureAttempted": true, "captureProduced": true, "captureOutputDelivered": false,
        "captureStage": "output_write", "windowStateChanged": true, "wokeFromMinimized": true,
        "minimizedWakeAttempted": true, "minimizedWakeApplied": true,
        "windowMinimizedBefore": true, "windowMinimizedAfter": false,
        "wakeZOrderAtBottom": false, "wakeZOrderAboveShell": null, "wakeZOrderBoundary": "unconfirmed",
        "foregroundPreserved": null, "cursorPreserved": false, "wgcError": "original WGC failure",
    });
    let result = Err(ProviderError::new(
        "provider_unavailable",
        "original output failure",
        payload.as_object().unwrap().clone(),
    ));
    let image = Err(ProviderError::unavailable("original PNG unavailable"));
    let record = capture_record(
        &result,
        &image,
        SessionSnapshot::default(),
        SessionSnapshot::default(),
        (None, None),
    );
    assert_eq!(record["resultKind"], json!("provider_error"));
    assert_eq!(record["error"]["message"], json!("original output failure"));
    assert_eq!(record["capture"]["route"], json!("printwindow"));
    assert_eq!(record["capture"]["windowStateChanged"], json!(true));
    assert_eq!(record["capture"]["captureProduced"], json!(true));
    assert_eq!(record["capture"]["captureOutputDelivered"], json!(false));
    assert_eq!(record["capture"]["captureStage"], json!("output_write"));
    assert_eq!(record["capture"]["wakeZOrderAtBottom"], json!(false));
    assert_eq!(record["capture"]["wakeZOrderAboveShell"], Value::Null);
    assert_eq!(record["capture"]["cursorPreserved"], json!(false));
    assert_eq!(
        record["fixtureSessionObservation"]["cursorPreserved"],
        Value::Null
    );
    assert_eq!(
        record["fixtureSessionObservation"]["lastInputTickBefore"],
        Value::Null
    );
    assert_eq!(record["originalPng"]["decoded"], json!(false));
    assert_eq!(record["originalPng"]["greenCenterObserved"], Value::Null);
    assert_eq!(
        record["originalPng"]["error"]["message"],
        json!("original PNG unavailable")
    );
}

#[test]
fn capture_fixture_record_does_not_promote_wrong_pixels_dimensions_or_decode_failure() {
    let result = Ok(
        json!({ "ok": true, "route": "wgc-d3d11", "width": 2, "height": 2 })
            .as_object()
            .unwrap()
            .clone(),
    );
    let snapshot = SessionSnapshot {
        foreground: Some(7),
        cursor: Some((10, 20)),
    };
    let red = Ok(DecodedRgba {
        width: 1,
        height: 1,
        rgba: vec![220, 20, 20, 255],
    });
    let record = capture_record(&result, &red, snapshot, snapshot, (Some(1), Some(1)));
    assert_eq!(record["originalPng"]["greenCenterObserved"], json!(false));
    assert_eq!(
        record["originalPng"]["reportedDimensionsMatch"],
        json!(false)
    );
    assert_eq!(record["capture"]["ok"], json!(true));
    assert!(record["capture"].get("verified").is_none());

    let image = decode_png_bytes(b"not a PNG");
    assert!(image.is_err());
    let record = capture_record(&result, &image, snapshot, snapshot, (Some(1), Some(1)));
    assert_eq!(record["resultKind"], json!("returned"));
    assert_eq!(record["originalPng"]["decoded"], json!(false));
    assert_eq!(record["originalPng"]["centerRgb"], Value::Null);
    assert_eq!(
        record["originalPng"]["reportedDimensionsMatch"],
        Value::Null
    );
    assert!(
        record["originalPng"]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("PNG")
    );
}
