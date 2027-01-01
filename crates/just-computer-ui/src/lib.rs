//! GPUI views for the Just Agent computer-use entry point (JA-09).
//!
//! - [`ComposerComputerUseChip`]: compact composer status chip with a popover for the master
//!   switch, session apps, per-app authorization requests, and a link to settings.
//! - [`ComputerUseSettingsView`]: full settings section with the default-off master switch,
//!   per-app grant controls, and behavior switches.
//!
//! Views render from local snapshots and report user intent through [`ComputerUseHost`].
//! They never write system authorization data or perform input themselves.

#![forbid(unsafe_code)]

mod actions;
pub mod chip;
pub mod host;
pub mod settings;

pub use chip::ComposerComputerUseChip;
pub use host::{ComputerUseHost, NoopComputerUseHost};
pub use settings::ComputerUseSettingsView;
