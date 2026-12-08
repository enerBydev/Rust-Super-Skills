//! Structured tracing: the "trace" pillar. Logs go to stderr so `--json`
//! reports on stdout stay machine-readable.

use std::io::IsTerminal;

/// Initialize the global subscriber. Safe to call twice (the second call is a
/// no-op), which keeps library consumers and tests quiet.
pub fn init() {
    let filter = std::env::var("RUSTSTACK_LOG")
        .ok()
        .and_then(|value| tracing_subscriber::EnvFilter::try_new(value).ok())
        .unwrap_or_else(|| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .with_ansi(std::io::stderr().is_terminal())
        .with_writer(std::io::stderr)
        .try_init();
}
