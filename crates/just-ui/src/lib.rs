//! Just Agent 的设计系统：主题 token、Windows 中文字体回退、基础组件与 CodexShell。
//!
//! just-ui 只做界面骨架与静态组件，不读数据、不接后端、不访问网络。

#![forbid(unsafe_code)]

pub mod brand;
mod brand_pixels;
pub mod components;
pub mod controls;
pub mod fonts;
pub mod icons;
pub mod motion;
pub mod session_panel;
pub mod shell;
pub mod theme;

pub use motion::{MotionSpeed, RevealSpec};
pub use shell::CodexShell;
pub use theme::{Theme, ThemeMode};
