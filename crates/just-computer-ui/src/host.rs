//! Host boundary for computer-use UI callbacks.
//!
//! The views never write an authorization database or change system settings themselves.
//! They keep a local snapshot for immediate rendering and report every user intent through
//! this trait; the host (ultimately JA-12) owns persistence and shared state.

use just_computer::{AppId, ComputerUseSettings, GrantDecision};

/// Integration callbacks implemented by the host application.
///
/// All methods default to no-ops, so a standalone preview can ignore them. A real host
/// should persist `ComputerUseState::persistent_grants()` and any `ComputerUseSettings`
/// in its own storage and push authoritative snapshots back with `set_state`/`set_settings`.
pub trait ComputerUseHost {
    /// The view created a new local UI session because the user switched computer use on
    /// without an existing session. The host may persist/identify this session id.
    fn session_started(&self, _session_id: &str) {}
    /// The user flipped the master switch.
    fn enabled_changed(&self, _enabled: bool) {}
    /// The user chose a grant decision for one app (AlwaysAllow/AlwaysDeny must be stored
    /// by the host in its own grant store, never in a system authorization database).
    fn grant_changed(&self, _app_id: &AppId, _decision: GrantDecision) {}
    /// The user flipped a settings switch (live preview / action animation / system input).
    fn settings_changed(&self, _settings: &ComputerUseSettings) {}
    /// The user asked to authorize a specific session app from the chip popover.
    fn request_grant(&self, _app_id: &AppId) {}
    /// The user asked to open the full computer-use settings section.
    fn open_settings(&self) {}
}

/// Convenience host that accepts every callback and does nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopComputerUseHost;

impl ComputerUseHost for NoopComputerUseHost {}
