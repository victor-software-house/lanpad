//! Native Mac capture, Windows input injection, and Windows service setup.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
mod windows_service;

use std::error::Error;
use std::fmt::{self, Display, Formatter};
use std::net::SocketAddr;

use lanpad_protocol::keymap::KeymapMode;
use lanpad_protocol::topology::Edge;
use lanpad_session::driver::ShutdownHandle;
use lanpad_session::{Identity, IdentityError, Peer, PublicKey, SessionError};

use crate::cli::ServiceAction;

/// Error from Mac capture, Windows injection, or Windows service steps.
#[derive(Debug)]
pub enum PlatformError {
    /// This host does not support the call.
    UnsupportedPlatform(&'static str),
    /// Host key error.
    Identity(IdentityError),
    /// Session loop error.
    Session(SessionError),
    /// Host call or rights error.
    Os(String),
}

impl Display for PlatformError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPlatform(msg) => write!(f, "unsupported platform: {msg}"),
            Self::Identity(err) => write!(f, "identity error: {err}"),
            Self::Session(err) => write!(f, "session error: {err}"),
            Self::Os(msg) => f.write_str(msg),
        }
    }
}

impl Error for PlatformError {}

impl From<IdentityError> for PlatformError {
    fn from(err: IdentityError) -> Self {
        Self::Identity(err)
    }
}

impl From<SessionError> for PlatformError {
    fn from(err: SessionError) -> Self {
        Self::Session(err)
    }
}

/// Runs the Mac capture and network sender until shutdown.
///
/// # Errors
///
/// Returns [`PlatformError::UnsupportedPlatform`] outside macOS.
/// Returns [`PlatformError`] if access checks, trackpad lookup, or the loop
/// fail.
pub fn run_sender(
    me: Identity,
    peer: Peer,
    shared_edge: Edge,
    keymap: KeymapMode,
    shutdown: ShutdownHandle,
) -> Result<(), PlatformError> {
    #[cfg(target_os = "macos")]
    {
        macos::run_sender(me, peer, shared_edge, keymap, shutdown)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (me, peer, shared_edge, keymap, shutdown);
        Err(PlatformError::UnsupportedPlatform(
            "sender capture is only supported on macOS",
        ))
    }
}

/// Runs the Windows receiver until shutdown.
///
/// # Errors
///
/// Returns [`PlatformError::UnsupportedPlatform`] outside Windows.
/// Also returns [`PlatformError`] if socket bind or Win32 setup fails.
pub fn run_receiver(
    me: Identity,
    trusted: Vec<PublicKey>,
    bind_addr: SocketAddr,
    return_edge: Edge,
    shutdown: ShutdownHandle,
) -> Result<(), PlatformError> {
    #[cfg(target_os = "windows")]
    {
        windows::run_receiver(me, trusted, bind_addr, return_edge, shutdown)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (me, trusted, bind_addr, return_edge, shutdown);
        Err(PlatformError::UnsupportedPlatform(
            "windows receiver is only supported on Windows",
        ))
    }
}

/// Installs, uninstalls, or runs the `LanpadService` Windows service.
///
/// # Errors
///
/// Returns [`PlatformError::UnsupportedPlatform`] outside Windows or
/// [`PlatformError`] if Service Control Manager calls fail.
pub fn run_service(action: ServiceAction, service_args: &[String]) -> Result<(), PlatformError> {
    #[cfg(target_os = "windows")]
    {
        windows_service::handle_service(action, service_args)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (action, service_args);
        Err(PlatformError::UnsupportedPlatform(
            "windows service control is only supported on Windows",
        ))
    }
}

/// Quotes one argument using Windows `CommandLineToArgvW` rules.
#[must_use]
pub fn quote_windows_arg(arg: &str) -> String {
    if !arg.is_empty()
        && !arg
            .chars()
            .any(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '"'))
    {
        return arg.to_owned();
    }
    let mut out = String::with_capacity(arg.len().saturating_add(4));
    out.push('"');
    let mut backslashes = 0_usize;
    for ch in arg.chars() {
        match ch {
            '\\' => {
                backslashes = backslashes.saturating_add(1);
            }
            '"' => {
                for _ in 0..backslashes.saturating_mul(2).saturating_add(1) {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            }
            other => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(other);
            }
        }
    }
    for _ in 0..backslashes.saturating_mul(2) {
        out.push('\\');
    }
    out.push('"');
    out
}
