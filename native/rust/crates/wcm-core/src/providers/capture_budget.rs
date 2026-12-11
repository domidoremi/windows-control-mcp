#[cfg(windows)]
use serde_json::json;

#[cfg(windows)]
use super::ProviderError;

/// Encoded PNG bytes before Base64 or MCP result formatting, not total memory.
pub(crate) const MAX_PNG_BYTES: usize = 16 * 1024 * 1024;

/// Default limit for each native packed pixel plane, not total process or GPU memory.
#[cfg(windows)]
pub(crate) const DEFAULT_FRAME_BYTE_BUDGET: u64 = 64 * 1024 * 1024;

/// A limit for each packed four-byte pixel plane, not total process or GPU memory.
#[cfg(windows)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct FrameByteBudget {
    max_bytes: u64,
}

#[cfg(windows)]
impl Default for FrameByteBudget {
    fn default() -> Self {
        Self::new(DEFAULT_FRAME_BYTE_BUDGET)
    }
}

#[cfg(windows)]
impl FrameByteBudget {
    pub(crate) const fn new(max_bytes: u64) -> Self {
        Self { max_bytes }
    }

    pub(crate) const fn max_bytes(self) -> u64 {
        self.max_bytes
    }

    pub(crate) fn validate(
        self,
        width: u32,
        height: u32,
        stage: &'static str,
    ) -> Result<(), FrameBudgetExceeded> {
        let frame_bytes = u64::from(width)
            .checked_mul(u64::from(height))
            .and_then(|pixels| pixels.checked_mul(4));
        if frame_bytes.is_some_and(|bytes| bytes <= self.max_bytes) {
            return Ok(());
        }
        Err(FrameBudgetExceeded {
            width,
            height,
            stage,
            frame_bytes,
            max_bytes: self.max_bytes,
        })
    }
}

#[cfg(windows)]
#[derive(Debug, Clone)]
pub(crate) struct FrameBudgetExceeded {
    width: u32,
    height: u32,
    stage: &'static str,
    frame_bytes: Option<u64>,
    max_bytes: u64,
}

#[cfg(windows)]
impl FrameBudgetExceeded {
    pub(crate) fn into_provider_error(self, route: &'static str) -> ProviderError {
        let payload = json!({
            "route": route,
            "captureAttempted": true,
            "captureProduced": false,
            "captureReliable": false,
            "dispatched": false,
            "observationCompleted": false,
            "observationStatus": "unavailable",
            "degradedReason": "capture_frame_budget_exceeded",
            "intrusiveFallbackRequired": false,
            "captureStage": self.stage,
            "captureFrameDimensions": { "width": self.width, "height": self.height },
            "captureFrameByteCount": self.frame_bytes,
            "captureFrameByteBudget": self.max_bytes,
            "overBudgetFrameAllocationAttempted": false,
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        ProviderError::new("budget_exceeded", self.to_string(), payload)
    }
}

#[cfg(windows)]
impl std::fmt::Display for FrameBudgetExceeded {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "Capture {}x{} at {} exceeds the {} byte packed-frame budget.",
            self.width, self.height, self.stage, self.max_bytes,
        )
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn default_native_frame_budget_accepts_4k_and_exact_limit_without_allocating() {
        let budget = FrameByteBudget::default();
        assert_eq!(budget.max_bytes(), 67_108_864);
        budget.validate(3840, 2160, "test").unwrap();
        budget.validate(4096, 4096, "test").unwrap();
        let error = budget
            .validate(4096, 4097, "test")
            .unwrap_err()
            .into_provider_error("test-route");
        assert_eq!(error.code, "budget_exceeded");
        assert_eq!(error.payload["captureFrameByteCount"], json!(67_125_248));
        assert_eq!(error.payload["captureFrameByteBudget"], json!(67_108_864));
        assert_eq!(error.payload["captureAttempted"], json!(true));
        assert_eq!(error.payload["captureProduced"], json!(false));
        assert_eq!(
            error.payload["overBudgetFrameAllocationAttempted"],
            json!(false)
        );
    }

    #[test]
    fn packed_frame_budget_checks_exact_size_boundary_and_overflow() {
        let budget = FrameByteBudget::new(16);
        budget.validate(2, 2, "test").unwrap();
        let error = budget
            .validate(3, 2, "test")
            .unwrap_err()
            .into_provider_error("test-route");
        assert_eq!(error.code, "budget_exceeded");
        assert_eq!(error.payload["captureFrameByteCount"], json!(24));
        assert_eq!(error.payload["captureFrameByteBudget"], json!(16));
        assert_eq!(
            error.payload["overBudgetFrameAllocationAttempted"],
            json!(false)
        );
        assert_eq!(error.payload["captureProduced"], json!(false));

        let overflow = budget
            .validate(u32::MAX, u32::MAX, "test")
            .unwrap_err()
            .into_provider_error("test-route");
        assert_eq!(
            overflow.payload["captureFrameByteCount"],
            serde_json::Value::Null
        );
        assert_eq!(
            overflow.payload["captureFrameDimensions"]["width"],
            json!(u32::MAX)
        );
    }
}
