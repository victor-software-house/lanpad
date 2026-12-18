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
use lanpad_protocol::protocol::{Buttons, PadSize, Screen};
use lanpad_protocol::topology::Edge;
use lanpad_session::driver::ShutdownHandle;
use lanpad_session::{Identity, IdentityError, Peer, PublicKey, SessionError};

use crate::cli::ServiceAction;

/// Environment variable overriding automatic synthetic touchpad scaling on
/// Windows (`1.0` disables scaling; valid range `0.25..=4.0`).
pub const TOUCHPAD_SCALE_ENV: &str = "LANPAD_TOUCHPAD_SCALE";

/// Fallback synthetic touchpad width in himetric units (0.01 mm).
pub const DEFAULT_TOUCHPAD_WIDTH_HIMETRIC: u32 = 13_000;

/// Fallback synthetic touchpad height in himetric units (0.01 mm).
pub const DEFAULT_TOUCHPAD_HEIGHT_HIMETRIC: u32 = 8_200;

const MIN_TOUCHPAD_HIMETRIC: u32 = 1_000;
const MAX_TOUCHPAD_HIMETRIC: u32 = 65_000;
const MIN_TOUCHPAD_SCALE: f64 = 0.25;
const MAX_TOUCHPAD_SCALE: f64 = 4.0;
const MAX_AUTO_TOUCHPAD_SCALE: f64 = 2.5;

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

/// Parses a synthetic touchpad scale override in `0.25..=4.0`.
#[must_use]
pub fn parse_touchpad_scale(raw: &str) -> Option<f64> {
    let val = raw.trim().parse::<f64>().ok()?;
    (val.is_finite() && (MIN_TOUCHPAD_SCALE..=MAX_TOUCHPAD_SCALE).contains(&val)).then_some(val)
}

/// Computes Windows touchpad size in himetric units (0.01 mm).
///
/// With `scale_override` set to `None`, scales the pad by the screen size ratio
/// clamped to `1.0..=2.5`.
/// This keeps pointer travel smooth on large Windows screens without changing
/// mouse settings.
/// Pass `Some(1.0)` to turn off auto-scaling.
#[must_use]
pub fn scale_touchpad_himetric(
    sender_pad: PadSize,
    sender_screen: Screen,
    receiver_screen: Screen,
    scale_override: Option<f64>,
) -> (u32, u32) {
    let (base_w, base_h) = if sender_pad.width > 0 && sender_pad.height > 0 {
        (
            u32::from(sender_pad.width).saturating_mul(10),
            u32::from(sender_pad.height).saturating_mul(10),
        )
    } else {
        (
            DEFAULT_TOUCHPAD_WIDTH_HIMETRIC,
            DEFAULT_TOUCHPAD_HEIGHT_HIMETRIC,
        )
    };

    let scale = match scale_override {
        Some(val) if val.is_finite() => val.clamp(MIN_TOUCHPAD_SCALE, MAX_TOUCHPAD_SCALE),
        Some(_) => 1.0,
        None => auto_touchpad_scale(sender_screen, receiver_screen),
    };

    (
        scale_dimension(base_w, scale),
        scale_dimension(base_h, scale),
    )
}

fn auto_touchpad_scale(sender_screen: Screen, receiver_screen: Screen) -> f64 {
    if sender_screen.width == 0
        || sender_screen.height == 0
        || receiver_screen.width == 0
        || receiver_screen.height == 0
    {
        return 1.0;
    }
    let sender_diag = f64::from(sender_screen.width).hypot(f64::from(sender_screen.height));
    let receiver_diag = f64::from(receiver_screen.width).hypot(f64::from(receiver_screen.height));
    (receiver_diag / sender_diag).clamp(1.0, MAX_AUTO_TOUCHPAD_SCALE)
}

fn scale_dimension(base: u32, scale: f64) -> u32 {
    let scaled = (f64::from(base) * scale).round().clamp(
        f64::from(MIN_TOUCHPAD_HIMETRIC),
        f64::from(MAX_TOUCHPAD_HIMETRIC),
    );
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "scaled is finite and clamped to [MIN_TOUCHPAD_HIMETRIC, MAX_TOUCHPAD_HIMETRIC]"
    )]
    let out = scaled as u32;
    out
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

/// Clickpad physical button transition for a Windows Precision Touchpad frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickpadButtonTransition {
    /// Physical clickpad button state did not change in this frame.
    None,
    /// Physical clickpad button transitioned from released to pressed.
    FirstButtonDown,
    /// Physical clickpad button transitioned from pressed to released.
    FirstButtonUp,
}

/// Tracks clickpad button and primary contact state across synthetic touchpad
/// snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClickpadState {
    button_down: bool,
    primary_id: Option<u8>,
}

impl ClickpadState {
    /// Creates an idle clickpad state with no pressed button or primary
    /// contact.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            button_down: false,
            primary_id: None,
        }
    }

    /// Returns `true` when `buttons` indicates a pressed clickpad switch.
    ///
    /// On a MacBook clickpad, one-finger clicks report [`Buttons::LEFT`] and
    /// two-finger clicks report [`Buttons::RIGHT`]; both correspond to the
    /// single physical clickpad switch (`POINTER_FLAG_FIRSTBUTTON`) on Windows.
    #[must_use]
    pub const fn is_clickpad_pressed(buttons: Buttons) -> bool {
        buttons.contains(Buttons::LEFT) || buttons.contains(Buttons::RIGHT)
    }

    /// Advances button and primary-contact state for a snapshot containing
    /// `contact_ids` and `buttons`.
    ///
    /// Returns `(button_down, transition, primary_id)` where `primary_id` is
    /// the contact that should carry `POINTER_FLAG_PRIMARY` for this frame
    /// (retained for the outgoing `UP` frame when all contacts lift).
    #[must_use]
    pub fn update(
        &mut self,
        contact_ids: &[u8],
        buttons: Buttons,
    ) -> (bool, ClickpadButtonTransition, Option<u8>) {
        let next_button = !contact_ids.is_empty() && Self::is_clickpad_pressed(buttons);
        let transition = match (self.button_down, next_button) {
            (false, true) => ClickpadButtonTransition::FirstButtonDown,
            (true, false) => ClickpadButtonTransition::FirstButtonUp,
            (false, false) | (true, true) => ClickpadButtonTransition::None,
        };
        self.button_down = next_button;

        let frame_primary = if contact_ids.is_empty() {
            self.primary_id.take()
        } else {
            let keep = self
                .primary_id
                .filter(|id| contact_ids.contains(id))
                .or_else(|| contact_ids.first().copied());
            self.primary_id = keep;
            keep
        };

        (next_button, transition, frame_primary)
    }

    /// Resets all clickpad state, returning the button transition and primary
    /// contact to attach to the release frame.
    #[must_use]
    pub fn release_all(&mut self) -> (ClickpadButtonTransition, Option<u8>) {
        let transition = if self.button_down {
            self.button_down = false;
            ClickpadButtonTransition::FirstButtonUp
        } else {
            ClickpadButtonTransition::None
        };
        (transition, self.primary_id.take())
    }
}
