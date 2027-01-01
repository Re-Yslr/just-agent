//! Pure computer-use permission state machine (no Win32 calls in this module).

use serde::{Deserialize, Serialize};
use std::borrow::Borrow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Opaque id of the active conversation/session.
pub type SessionId = String;

/// Stable identity for an application grant.
///
/// Prefer [`AppId::from_exe_path`] (normalized exe path). When no exe path is available,
/// use [`AppId::from_window_identity`] with the process name and window class. Pids and
/// window ids are deliberately not used as persistent identity because they change between runs.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AppId(String);

impl AppId {
    /// Build a normalized app id. Raw Windows executable paths, `exe:` ids, window
    /// identities, and opaque values all go through this single normalization entry.
    pub fn new(value: impl AsRef<str>) -> Self {
        let value = value.as_ref();
        let trimmed = value.trim();
        let lower = trimmed.to_lowercase();
        if let Some(path) = lower.strip_prefix("exe:") {
            return Self::from_exe_path(path);
        }
        if lower.starts_with("window:") || lower.starts_with("window-id:") {
            return Self(lower);
        }
        if trimmed.contains('\\') || trimmed.contains('/') || has_windows_drive_prefix(trimmed) {
            return Self::from_exe_path(trimmed);
        }
        Self(trimmed.to_string())
    }

    /// Build a stable id from an executable path (forward slashes, lowercase).
    pub fn from_exe_path(path: &str) -> Self {
        let normalized = path.trim().replace('\\', "/").to_lowercase();
        let normalized = normalized.strip_prefix("exe:").unwrap_or(&normalized);
        Self(format!("exe:{normalized}"))
    }

    /// Fallback identity when the executable path is unavailable.
    pub fn from_window_identity(process_name: &str, window_class: &str) -> Self {
        let process = process_name.trim().to_lowercase();
        let class = window_class.trim().to_lowercase();
        if class.is_empty() {
            Self(format!("window:{process}"))
        } else {
            Self(format!("window:{process}:{class}"))
        }
    }

    /// Raw opaque id (for persistence keys and diagnostics).
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Short display name derived from the id (file name for `exe:` ids).
    pub fn display_name(&self) -> &str {
        if let Some(path) = self.0.strip_prefix("exe:") {
            return path.rsplit('/').next().unwrap_or(path);
        }
        if let Some(rest) = self.0.strip_prefix("window:") {
            return rest.split(':').next().unwrap_or(rest);
        }
        self.0.rsplit('/').next().unwrap_or(&self.0)
    }

    /// True for an empty id.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

fn has_windows_drive_prefix(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

impl From<&str> for AppId {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for AppId {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl AsRef<str> for AppId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Borrow<str> for AppId {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AppId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The user decision for one application.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GrantDecision {
    /// Ask every time (the default; also what an explicit revoke returns to).
    #[default]
    Ask,
    /// Allow for the current session only; cleared when the session ends.
    AllowOnce,
    /// Persistently allow this app until revoked.
    AlwaysAllow,
    /// Persistently deny this app until revoked.
    AlwaysDeny,
}

impl GrantDecision {
    /// Both temporary and persistent allow decisions.
    pub const fn is_allow(self) -> bool {
        matches!(self, Self::AllowOnce | Self::AlwaysAllow)
    }

    /// Only AlwaysAllow / AlwaysDeny survive the end of a session.
    pub const fn is_persistent(self) -> bool {
        matches!(self, Self::AlwaysAllow | Self::AlwaysDeny)
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Ask => "再次询问",
            Self::AllowOnce => "本次允许",
            Self::AlwaysAllow => "始终允许",
            Self::AlwaysDeny => "始终拒绝",
        }
    }

    pub const fn id_slug(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::AllowOnce => "allow-once",
            Self::AlwaysAllow => "always-allow",
            Self::AlwaysDeny => "always-deny",
        }
    }
}

/// Stored grant for one app: stable app id + current user decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppGrant {
    pub app_id: AppId,
    pub decision: GrantDecision,
}

impl AppGrant {
    pub fn new(app_id: impl Into<AppId>, decision: GrantDecision) -> Self {
        Self { app_id: app_id.into(), decision }
    }

    pub fn ask(app_id: impl Into<AppId>) -> Self {
        Self::new(app_id, GrantDecision::Ask)
    }
}

/// Result of asking whether the current session may operate an app.
///
/// This is the only API that should gate real input; `is_allowed()` is true only when
/// computer use is enabled, a session is active, and the app has an AllowOnce/AlwaysAllow
/// decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessDecision {
    /// Computer use is switched off or no session is active (or the session has ended).
    Disabled,
    /// The master switch is on, but this app has no allow grant yet.
    Ask,
    /// Allowed for this session only.
    AllowedOnce,
    /// Allowed persistently.
    AllowedAlways,
    /// Persistently denied.
    Denied,
}

impl AccessDecision {
    /// Security gate: only enabled + allow returns true.
    pub const fn is_allowed(self) -> bool {
        matches!(self, Self::AllowedOnce | Self::AllowedAlways)
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Disabled => "已关闭",
            Self::Ask => "需询问",
            Self::AllowedOnce => "本次允许",
            Self::AllowedAlways => "始终允许",
            Self::Denied => "始终拒绝",
        }
    }
}

/// Settings shown by the computer-use settings page. None of these persist on their own;
/// the host decides where to store them. System-level input defaults to off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ComputerUseSettings {
    /// Show a live preview while an action runs.
    pub live_preview: bool,
    /// Show a visual action animation.
    pub action_animation: bool,
    /// Allow requesting system-level mouse and keyboard input (default false).
    pub allow_system_input: bool,
}

impl Default for ComputerUseSettings {
    fn default() -> Self {
        Self { live_preview: true, action_animation: true, allow_system_input: false }
    }
}

impl ComputerUseSettings {
    /// True only when the user explicitly enabled system-level input.
    pub const fn system_input_enabled(&self) -> bool {
        self.allow_system_input
    }
}

/// The computer-use state for one active session.
///
/// Defaults are safe: disabled, no session, no active apps, no grants. AlwaysAllow and
/// AlwaysDeny live only in this state (its own grant store) and survive `end_session`;
/// AllowOnce and explicit Ask entries are cleared when a session ends. The host persists
/// [`ComputerUseState::persistent_grants`] in its own storage; this crate never writes a
/// system authorization database. The session gate is `enabled && session_id.is_some()`;
/// `set_enabled(false)` only pauses (keeping the session and temporary grants), while
/// `end_session()` ends the session and clears temporary state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ComputerUseState {
    /// Master switch; default false.
    pub enabled: bool,
    /// The current session/conversation id, if a session is active.
    pub session_id: Option<SessionId>,
    /// Apps used in the current session (sorted, unique).
    pub active_apps: BTreeSet<AppId>,
    /// Grants keyed by stable app id. AlwaysAllow/AlwaysDeny are the persistent entries.
    pub grants: BTreeMap<AppId, AppGrant>,
}

impl ComputerUseState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn active_session(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    /// Start (or switch to) a session. A new session clears active apps and temporary
    /// (non-Always) grants. This does **not** turn computer use on: the master switch is a
    /// separate explicit opt-in, so callers apply it only after the user/session approval.
    pub fn begin_session(&mut self, session_id: impl Into<SessionId>) {
        let session_id = session_id.into();
        if self.session_id.as_deref() != Some(session_id.as_str()) {
            self.active_apps.clear();
            self.reset_temporary_grants();
        }
        self.session_id = Some(session_id);
    }

    /// End the session: switch off, clear active apps and temporary grants.
    /// AlwaysAllow / AlwaysDeny entries are kept for the next session.
    pub fn end_session(&mut self) {
        self.enabled = false;
        self.session_id = None;
        self.active_apps.clear();
        self.reset_temporary_grants();
    }

    /// Turn the master switch on or off without ending the session. Turning it off only
    /// pauses access and keeps the session id, active apps, and AllowOnce grants until
    /// [`Self::end_session`] is called.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Toggle the master switch and return the new state.
    pub fn toggle_enabled(&mut self) -> bool {
        let next = !self.enabled;
        self.set_enabled(next);
        next
    }

    /// Store a user decision for one app. `app_id` is normalized through [`AppId::new`].
    /// `Ask` is stored explicitly so the settings page can show "再次询问" until the
    /// session ends.
    pub fn set_decision(&mut self, app_id: impl AsRef<str>, decision: GrantDecision) {
        let app_id = AppId::new(app_id);
        self.grants.insert(app_id.clone(), AppGrant::new(app_id, decision));
    }

    pub fn set_grant(&mut self, grant: AppGrant) {
        let app_id = AppId::new(grant.app_id.as_str());
        self.grants.insert(app_id.clone(), AppGrant::new(app_id, grant.decision));
    }

    /// Revoke a grant and return the app to "ask again". Returns false when unknown.
    pub fn revoke(&mut self, app_id: &str) -> bool {
        let app_id = AppId::new(app_id);
        let Some(grant) = self.grants.get_mut(&app_id) else {
            return false;
        };
        grant.decision = GrantDecision::Ask;
        true
    }

    /// The effective stored decision for an app (Ask when no entry exists).
    pub fn decision_for(&self, app_id: &str) -> GrantDecision {
        let app_id = AppId::new(app_id);
        self.grants.get(&app_id).map(|grant| grant.decision).unwrap_or_default()
    }

    /// Query remaining permission for an app. This is the security gate.
    pub fn check_access(&self, app_id: &str) -> AccessDecision {
        if !self.enabled || self.session_id.is_none() {
            return AccessDecision::Disabled;
        }
        match self.decision_for(app_id) {
            GrantDecision::Ask => AccessDecision::Ask,
            GrantDecision::AllowOnce => AccessDecision::AllowedOnce,
            GrantDecision::AlwaysAllow => AccessDecision::AllowedAlways,
            GrantDecision::AlwaysDeny => AccessDecision::Denied,
        }
    }

    pub fn can_use_app(&self, app_id: &str) -> bool {
        self.check_access(app_id).is_allowed()
    }

    /// Record that the current session used an app (ignored while disabled).
    pub fn record_active_app(&mut self, app_id: impl AsRef<str>) {
        if self.enabled {
            self.active_apps.insert(AppId::new(app_id));
        }
    }

    pub fn active_app_count(&self) -> usize {
        self.active_apps.len()
    }

    /// Iterate grants in stable app-id order.
    pub fn grants(&self) -> impl Iterator<Item = &AppGrant> {
        self.grants.values()
    }

    /// The persistent AlwaysAllow / AlwaysDeny entries, sorted by app id.
    pub fn persistent_grants(&self) -> Vec<AppGrant> {
        self.grants.values().filter(|grant| grant.decision.is_persistent()).cloned().collect()
    }

    /// Replace persistent grants with those loaded from the host store.
    /// Non-persistent decisions are never restored.
    pub fn restore_persistent_grants(&mut self, grants: impl IntoIterator<Item = AppGrant>) {
        self.grants.retain(|_, grant| !grant.decision.is_persistent());
        for grant in grants {
            if grant.decision.is_persistent() {
                let app_id = AppId::new(grant.app_id.as_str());
                self.grants.insert(app_id.clone(), AppGrant::new(app_id, grant.decision));
            }
        }
    }

    /// Clear AllowOnce and explicit Ask entries; keep AlwaysAllow / AlwaysDeny.
    pub fn reset_temporary_grants(&mut self) {
        self.grants.retain(|_, grant| grant.decision.is_persistent());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_safe() {
        let state = ComputerUseState::default();
        assert!(!state.enabled);
        assert!(!state.is_enabled());
        assert_eq!(state.session_id, None);
        assert!(state.active_apps.is_empty());
        assert!(state.grants.is_empty());
        assert_eq!(state.decision_for("exe:c:/demo/app.exe"), GrantDecision::Ask);
        assert_eq!(state.check_access("exe:c:/demo/app.exe"), AccessDecision::Disabled);
        assert!(!state.can_use_app("exe:c:/demo/app.exe"));
    }

    #[test]
    fn disabled_never_allows_even_with_always_allow() {
        let mut state = ComputerUseState::default();
        state.set_decision("exe:c:/demo/app.exe", GrantDecision::AlwaysAllow);
        assert_eq!(state.check_access("exe:c:/demo/app.exe"), AccessDecision::Disabled);
        assert!(!state.can_use_app("exe:c:/demo/app.exe"));
        state.begin_session("conv-1");
        assert_eq!(state.check_access("exe:c:/demo/app.exe"), AccessDecision::Disabled);
        state.set_enabled(true);
        assert_eq!(state.check_access("exe:c:/demo/app.exe"), AccessDecision::AllowedAlways);
        state.set_enabled(false);
        assert_eq!(state.check_access("exe:c:/demo/app.exe"), AccessDecision::Disabled);
    }

    #[test]
    fn enabled_without_a_session_never_allows() {
        let mut state = ComputerUseState::new();
        let app = "exe:c:/demo/app.exe";
        state.set_decision(app, GrantDecision::AlwaysAllow);
        state.set_enabled(true);
        assert!(state.enabled);
        assert_eq!(state.active_session(), None);
        assert_eq!(state.check_access(app), AccessDecision::Disabled);
        assert!(!state.can_use_app(app));
        state.set_decision(app, GrantDecision::AllowOnce);
        assert_eq!(state.check_access(app), AccessDecision::Disabled);
        state.begin_session("conv-1");
        assert_eq!(state.decision_for(app), GrantDecision::Ask);
        assert_eq!(state.check_access(app), AccessDecision::Ask);
        state.set_decision(app, GrantDecision::AllowOnce);
        assert_eq!(state.check_access(app), AccessDecision::AllowedOnce);
    }

    #[test]
    fn switching_off_preserves_session_apps_and_allow_once_until_end_session() {
        let mut state = ComputerUseState::new();
        let app = "exe:c:/demo/notes.exe";
        state.begin_session("conv-1");
        state.set_enabled(true);
        state.set_decision(app, GrantDecision::AllowOnce);
        state.record_active_app(app);
        assert_eq!(state.check_access(app), AccessDecision::AllowedOnce);

        assert!(!state.toggle_enabled());
        assert!(!state.enabled);
        assert_eq!(state.active_session(), Some("conv-1"));
        assert_eq!(state.active_app_count(), 1);
        assert_eq!(state.decision_for(app), GrantDecision::AllowOnce);
        assert_eq!(state.check_access(app), AccessDecision::Disabled);

        assert!(state.toggle_enabled());
        assert_eq!(state.check_access(app), AccessDecision::AllowedOnce);

        state.end_session();
        assert!(!state.enabled);
        assert_eq!(state.active_session(), None);
        assert_eq!(state.active_app_count(), 0);
        assert_eq!(state.decision_for(app), GrantDecision::Ask);
        assert_eq!(state.check_access(app), AccessDecision::Disabled);
    }

    #[test]
    fn ask_is_default_and_deny_is_respected() {
        let mut state = ComputerUseState::new();
        state.begin_session("conv-1");
        assert!(!state.enabled, "beginning a session must not switch computer use on");
        state.set_enabled(true);
        assert!(state.enabled);
        assert_eq!(state.active_session(), Some("conv-1"));
        assert_eq!(state.check_access("exe:c:/demo/unknown.exe"), AccessDecision::Ask);
        state.set_decision("exe:c:/demo/unknown.exe", GrantDecision::AlwaysDeny);
        assert_eq!(state.check_access("exe:c:/demo/unknown.exe"), AccessDecision::Denied);
        assert!(!state.can_use_app("exe:c:/demo/unknown.exe"));
    }

    #[test]
    fn allow_once_does_not_cross_sessions() {
        let mut state = ComputerUseState::new();
        let app = "exe:c:/demo/notepad.exe";
        state.begin_session("conv-1");
        state.set_enabled(true);
        state.set_decision(app, GrantDecision::AllowOnce);
        assert_eq!(state.check_access(app), AccessDecision::AllowedOnce);
        state.end_session();
        assert!(!state.enabled);
        assert_eq!(state.check_access(app), AccessDecision::Disabled);
        state.begin_session("conv-2");
        assert!(!state.enabled, "a new session must wait for an explicit master switch");
        assert_eq!(state.check_access(app), AccessDecision::Disabled);
        state.set_enabled(true);
        assert_eq!(state.decision_for(app), GrantDecision::Ask);
        assert_eq!(state.check_access(app), AccessDecision::Ask);
    }

    #[test]
    fn always_grants_survive_and_can_be_revoked() {
        let mut state = ComputerUseState::new();
        let allow = "exe:c:/demo/a.exe";
        let deny = "exe:c:/demo/b.exe";
        state.begin_session("conv-1");
        state.set_enabled(true);
        state.set_decision(allow, GrantDecision::AlwaysAllow);
        state.set_decision(deny, GrantDecision::AlwaysDeny);
        state.set_decision("exe:c:/demo/temp.exe", GrantDecision::AllowOnce);
        assert_eq!(state.persistent_grants().len(), 2);
        state.end_session();
        assert_eq!(state.persistent_grants().len(), 2);
        state.begin_session("conv-2");
        state.set_enabled(true);
        assert_eq!(state.check_access(allow), AccessDecision::AllowedAlways);
        assert_eq!(state.check_access(deny), AccessDecision::Denied);
        assert_eq!(state.check_access("exe:c:/demo/temp.exe"), AccessDecision::Ask);
        assert!(state.revoke(allow));
        assert_eq!(state.check_access(allow), AccessDecision::Ask);
        assert_eq!(state.decision_for(allow), GrantDecision::Ask);
        assert!(!state.revoke("exe:c:/demo/never.exe"));
        assert_eq!(state.persistent_grants().len(), 1);
        assert!(state.revoke(deny));
        assert_eq!(state.check_access(deny), AccessDecision::Ask);
        assert!(state.persistent_grants().is_empty());
    }

    #[test]
    fn active_apps_are_session_scoped_and_counted() {
        let mut state = ComputerUseState::new();
        state.record_active_app("exe:c:/demo/a.exe");
        assert_eq!(state.active_app_count(), 0);
        state.begin_session("conv-1");
        state.set_enabled(true);
        state.record_active_app("exe:c:/demo/a.exe");
        state.record_active_app("exe:c:/demo/a.exe");
        state.record_active_app("exe:c:/demo/b.exe");
        assert_eq!(state.active_app_count(), 2);
        state.end_session();
        assert_eq!(state.active_app_count(), 0);
    }

    #[test]
    fn switching_sessions_clears_temporary_but_keeps_always() {
        let mut state = ComputerUseState::new();
        state.begin_session("conv-1");
        state.set_enabled(true);
        state.set_decision("exe:c:/demo/once.exe", GrantDecision::AllowOnce);
        state.set_decision("exe:c:/demo/always.exe", GrantDecision::AlwaysAllow);
        state.record_active_app("exe:c:/demo/once.exe");
        state.begin_session("conv-2");
        assert_eq!(state.active_app_count(), 0);
        assert_eq!(state.decision_for("exe:c:/demo/once.exe"), GrantDecision::Ask);
        assert_eq!(state.decision_for("exe:c:/demo/always.exe"), GrantDecision::AlwaysAllow);
    }

    #[test]
    fn persistent_grants_round_trip_through_restore() {
        let mut source = ComputerUseState::new();
        source.set_decision("exe:c:/demo/a.exe", GrantDecision::AlwaysAllow);
        source.set_decision("exe:c:/demo/b.exe", GrantDecision::AlwaysDeny);
        source.set_decision("exe:c:/demo/c.exe", GrantDecision::AllowOnce);
        let stored = source.persistent_grants();
        let mut restored = ComputerUseState::new();
        restored.restore_persistent_grants(stored);
        assert_eq!(restored.persistent_grants().len(), 2);
        restored.begin_session("conv-9");
        assert!(!restored.enabled, "restoring grants must not implicitly enable computer use");
        restored.set_enabled(true);
        assert_eq!(restored.check_access("exe:c:/demo/a.exe"), AccessDecision::AllowedAlways);
        assert_eq!(restored.check_access("exe:c:/demo/b.exe"), AccessDecision::Denied);
        assert_eq!(restored.check_access("exe:c:/demo/c.exe"), AccessDecision::Ask);
    }

    #[test]
    fn settings_default_system_input_off() {
        let settings = ComputerUseSettings::default();
        assert!(!settings.allow_system_input);
        assert!(!settings.system_input_enabled());
        assert!(settings.live_preview);
        assert!(settings.action_animation);
        let restored: ComputerUseSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(restored, settings);
    }

    #[test]
    fn app_ids_are_stable_and_serializable() {
        let from_exe = AppId::from_exe_path(r"C:\Demo\App.EXE");
        assert_eq!(from_exe.as_str(), "exe:c:/demo/app.exe");
        assert_eq!(from_exe.display_name(), "app.exe");
        let fallback = AppId::from_window_identity("chrome.exe", "Chrome_WidgetWin_1");
        assert_eq!(fallback.as_str(), "window:chrome.exe:chrome_widgetwin_1");
        assert_eq!(fallback.display_name(), "chrome.exe");
        let json = serde_json::to_string(&from_exe).unwrap();
        assert_eq!(serde_json::from_str::<AppId>(&json).unwrap(), from_exe);
    }

    #[test]
    fn app_ids_normalize_windows_paths_for_every_decision_api() {
        let canonical = AppId::from_exe_path(r"C:\Demo\App.EXE");
        assert_eq!(canonical.as_str(), "exe:c:/demo/app.exe");
        assert_eq!(AppId::new(r"C:\Demo\App.EXE"), canonical);
        assert_eq!(AppId::new(r"exe:C:\Demo\App.EXE"), canonical);
        assert_eq!(AppId::new("c:/demo/app.exe"), canonical);
        assert_eq!(
            AppId::new("window:Chrome.EXE:Chrome_WidgetWin_1").as_str(),
            "window:chrome.exe:chrome_widgetwin_1",
        );

        let mut state = ComputerUseState::new();
        state.begin_session("conv-1");
        state.set_enabled(true);
        state.set_decision(r"C:\Demo\App.EXE", GrantDecision::AllowOnce);
        assert_eq!(state.decision_for("c:/demo/app.exe"), GrantDecision::AllowOnce);
        assert_eq!(state.decision_for(r"exe:C:\Demo\App.EXE"), GrantDecision::AllowOnce);
        assert_eq!(state.check_access(r"C:\Demo\App.EXE"), AccessDecision::AllowedOnce);
        state.record_active_app(r"C:\Demo\App.EXE");
        assert!(state.active_apps.contains(&canonical));
        assert!(state.revoke("C:/Demo/App.exe"));
        assert_eq!(state.decision_for(canonical.as_str()), GrantDecision::Ask);
    }

    #[test]
    fn state_round_trips_through_serde() {
        let mut state = ComputerUseState::new();
        state.begin_session("conv-1");
        state.set_enabled(true);
        state.set_decision("exe:c:/demo/a.exe", GrantDecision::AllowOnce);
        state.record_active_app("exe:c:/demo/a.exe");
        let json = serde_json::to_string(&state).unwrap();
        assert_eq!(serde_json::from_str::<ComputerUseState>(&json).unwrap(), state);
        let defaults: ComputerUseState = serde_json::from_str("{}").unwrap();
        assert_eq!(defaults, ComputerUseState::default());
    }
}
