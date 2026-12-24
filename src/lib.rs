//! QSpeedKeyVision library crate: domain, platform, rendering, settings and the
//! application shell.
//!
//! `src/main.rs` is only a thin entry point. Keeping the logic in a library
//! lets `cargo test` link the unit-test harness *without* the executable's
//! `requireAdministrator` manifest, which would otherwise make every test run
//! fail with error 740 (the requested operation requires elevation).

pub mod app;
pub mod core;
pub mod platform;
mod render;
mod settings;
