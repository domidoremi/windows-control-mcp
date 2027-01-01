#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

#[cfg(windows)]
mod charmap_occluder;
#[cfg(windows)]
mod charmap_process;
pub mod charmap_suite;
mod fixture_pixels;
mod fixture_process;
pub mod fixture_window;
pub mod handshake;
pub mod mcp_client;
pub mod suites;

pub fn smoke_version() -> &'static str {
    wcm_core::SERVER_VERSION
}

#[cfg(test)]
mod tests {
    use crate::suites::run_install_rollback_smoke;

    #[test]
    fn install_rollback_smoke_roundtrip_passes() -> Result<(), String> {
        let report = run_install_rollback_smoke(None)?;
        assert!(report.ok);
        assert_eq!(report.suite, "install-rollback");
        assert_eq!(report.step_count, 4);
        Ok(())
    }
}
