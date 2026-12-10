#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub fn smoke_version() -> &'static str {
    wcm_core::SERVER_VERSION
}
