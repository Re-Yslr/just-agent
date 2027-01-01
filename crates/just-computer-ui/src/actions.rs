//! Shared state transitions used by both computer-use views.

use std::sync::atomic::{AtomicU64, Ordering};

use just_computer::{AppId, ComputerUseState, GrantDecision};

use crate::host::ComputerUseHost;

static UI_SESSION_COUNTER: AtomicU64 = AtomicU64::new(1);

fn next_ui_session_id() -> String {
    let sequence = UI_SESSION_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("computer-use-ui-session-{sequence}")
}

/// Toggle the master switch. Turning it on without a session creates a local UI session
/// first so `enabled && session_id.is_some()` holds and the host can identify the session.
/// Turning it off only pauses; the session and its temporary grants stay until `end_session`.
pub(crate) fn toggle_enabled(state: &mut ComputerUseState, host: Option<&dyn ComputerUseHost>) -> bool {
    let enabled = !state.enabled;
    if enabled && state.session_id.is_none() {
        let session_id = next_ui_session_id();
        state.begin_session(session_id.clone());
        if let Some(host) = host {
            host.session_started(&session_id);
        }
    }
    state.set_enabled(enabled);
    if let Some(host) = host {
        host.enabled_changed(enabled);
    }
    enabled
}

/// Apply a decision through the normalized [`AppId`] key and report that same key to the host.
pub(crate) fn set_decision(
    state: &mut ComputerUseState,
    host: Option<&dyn ComputerUseHost>,
    app_id: impl AsRef<str>,
    decision: GrantDecision,
) {
    let app_id = AppId::new(app_id);
    state.set_decision(app_id.as_str(), decision);
    if let Some(host) = host {
        host.grant_changed(&app_id, decision);
    }
}

#[cfg(test)]
mod tests {
    use just_computer::{ComputerUseState, GrantDecision};

    use super::toggle_enabled;

    #[test]
    fn enabling_without_session_creates_one_and_off_preserves_it() {
        let mut state = ComputerUseState::default();
        assert!(toggle_enabled(&mut state, None));
        let session = state.active_session().expect("enabling must establish a session").to_string();
        assert!(state.enabled);
        assert!(!toggle_enabled(&mut state, None));
        assert!(!state.enabled);
        assert_eq!(state.active_session(), Some(session.as_str()));
        assert!(toggle_enabled(&mut state, None));
        assert_eq!(state.active_session(), Some(session.as_str()));
        state.set_decision("exe:c:/demo/app.exe", GrantDecision::AllowOnce);
        assert!(state.can_use_app("exe:c:/demo/app.exe"));
        state.set_enabled(false);
        assert!(!state.can_use_app("exe:c:/demo/app.exe"));
        assert_eq!(state.decision_for("exe:c:/demo/app.exe"), GrantDecision::AllowOnce);
        assert!(toggle_enabled(&mut state, None));
        assert!(state.can_use_app("exe:c:/demo/app.exe"));
    }
}
