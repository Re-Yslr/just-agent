//! Just Agent computer-use foundation (JA-09).
//!
//! This crate contains:
//! - a pure, default-off permission state machine ([`ComputerUseState`]);
//! - read-only Windows window enumeration and window-to-RGBA/PNG capture;
//! - an input-driver boundary that currently returns [`InputError::NotSupportedForNow`].
//!
//! It never writes the Windows authorization database, never injects input, and never
//! stores credentials. Persistent AlwaysAllow/AlwaysDeny grants live in the state
//! snapshot returned by [`ComputerUseState::persistent_grants`]; the host decides where
//! to persist that snapshot. See README.md for the API contract and examples.

#![deny(unsafe_op_in_unsafe_fn)]

pub mod input;
pub mod state;
pub mod windows;

pub use input::{InputAction, InputDriver, InputError, MouseButton, UnsupportedInputDriver};
pub use state::{
    AccessDecision, AppGrant, AppId, ComputerUseSettings, ComputerUseState, GrantDecision, SessionId,
};
pub use windows::{
    CapturedScreenshot, ScreenRect, WindowId, WindowInfo, capture_window_screenshot,
    list_visible_top_level_windows,
};
