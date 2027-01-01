//! Just Agent desktop integration library (JA-12).
//!
//! The binary entry point and the headless end-to-end tests share the same root view, background
//! backend, and workflow runtime adapter. All filesystem/SQLite/pi/workflow work stays behind the
//! background worker boundary in [`backend`].

pub mod app;
pub mod backend;
pub mod composer_sources;
pub mod environment_ui;
pub mod file_index;
pub mod hooks_ui;
pub use just_platform_win::provider_probe;
pub mod runtime_wiring;
pub mod workflow;
