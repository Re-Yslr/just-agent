//! Input-driver boundary. Real keyboard/mouse injection is intentionally not implemented in
//! this ticket: the only driver here returns `NotSupportedForNow`.

use crate::windows::WindowId;
use serde::{Deserialize, Serialize};
use std::fmt;

/// A requested input action. Kept as plain data so a later ticket can implement a driver
/// without changing the boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InputAction {
    MoveMouse { x: i32, y: i32 },
    Click { x: i32, y: i32, button: MouseButton },
    Scroll { x: i32, y: i32, delta_x: i32, delta_y: i32 },
    KeyPress { key: String },
    TypeText { text: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

/// Error returned by an input driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputError {
    /// This build only provides read-only inspection (enumeration + screenshots).
    NotSupportedForNow,
}

impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotSupportedForNow => f.write_str("当前阶段仅支持只读窗口枚举与截图，尚未实现系统输入"),
        }
    }
}

impl std::error::Error for InputError {}

/// Input driver boundary. Implementations must be supplied by a later ticket; this
/// ticket intentionally ships only [`UnsupportedInputDriver`].
pub trait InputDriver: Send + Sync {
    fn perform(&self, window_id: WindowId, action: &InputAction) -> Result<(), InputError>;
}

/// Safe stub driver: every action returns [`InputError::NotSupportedForNow`].
#[derive(Debug, Clone, Copy, Default)]
pub struct UnsupportedInputDriver;

impl InputDriver for UnsupportedInputDriver {
    fn perform(&self, _window_id: WindowId, _action: &InputAction) -> Result<(), InputError> {
        Err(InputError::NotSupportedForNow)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_driver_is_explicitly_not_supported_for_now() {
        let driver = UnsupportedInputDriver;
        let action = InputAction::Click { x: 10, y: 20, button: MouseButton::Left };
        assert_eq!(driver.perform(1, &action), Err(InputError::NotSupportedForNow));
        assert!(InputError::NotSupportedForNow.to_string().contains("尚未实现"));
    }
}
