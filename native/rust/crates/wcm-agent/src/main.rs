#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

fn main() {
    let _ = (
        wcm_agent::DEFAULT_AGENT_HOST,
        wcm_agent::DEFAULT_AGENT_PORT,
    );
}
