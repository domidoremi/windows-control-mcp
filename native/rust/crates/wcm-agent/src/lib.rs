#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub const DEFAULT_AGENT_HOST: &str = "127.0.0.1";
pub const DEFAULT_AGENT_PORT: u16 = 43127;

#[cfg(test)]
mod tests {
    use super::{DEFAULT_AGENT_HOST, DEFAULT_AGENT_PORT};

    #[test]
    fn default_endpoint_matches_contract() {
        assert_eq!(DEFAULT_AGENT_HOST, "127.0.0.1");
        assert_eq!(DEFAULT_AGENT_PORT, 43127);
    }
}
