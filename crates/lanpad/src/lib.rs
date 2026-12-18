//! Use a Mac keyboard and trackpad on a Windows computer.

pub mod cli;
pub mod clipboard;
pub mod launchd;
pub mod platform;

pub use lanpad_protocol::{focus, keymap, protocol, topology};
pub use lanpad_session as session;
