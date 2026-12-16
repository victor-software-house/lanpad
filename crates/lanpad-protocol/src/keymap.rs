//! Keyboard usage translation tables and scan-code mappings.

use core::error::Error;
use core::fmt::{self, Display, Formatter};
use core::str::FromStr;

/// Standard Universal Serial Bus (USB) Human Interface Device (HID) keyboard
/// usage identifiers (Usage Page `0x07`).
pub mod hid {
    /// Letter `C`.
    pub const KEY_C: u16 = 0x06;
    /// Letter `S`.
    pub const KEY_S: u16 = 0x16;
    /// Letter `V`.
    pub const KEY_V: u16 = 0x19;
    /// Escape.
    pub const KEY_ESCAPE: u16 = 0x29;
    /// Tab.
    pub const KEY_TAB: u16 = 0x2b;
    /// Caps Lock.
    pub const KEY_CAPSLOCK: u16 = 0x39;
    /// Left Control.
    pub const KEY_LCTRL: u16 = 0xe0;
    /// Left Shift.
    pub const KEY_LSHIFT: u16 = 0xe1;
    /// Left Alt / Option.
    pub const KEY_LALT: u16 = 0xe2;
    /// Left GUI / Command / Win.
    pub const KEY_LGUI: u16 = 0xe3;
    /// Right Control.
    pub const KEY_RCTRL: u16 = 0xe4;
    /// Right Shift.
    pub const KEY_RSHIFT: u16 = 0xe5;
    /// Right Alt / Option.
    pub const KEY_RALT: u16 = 0xe6;
    /// Right GUI / Command / Win.
    pub const KEY_RGUI: u16 = 0xe7;
}

/// Error returned when parsing a [`KeymapMode`] from text fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidKeymapMode(String);

impl Display for InvalidKeymapMode {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "invalid keymap mode '{}'; expected smart or raw", self.0)
    }
}

impl Error for InvalidKeymapMode {}

/// Modifier translation policy between Mac and Windows hosts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeymapMode {
    /// Swap Command (`GUI`) and Control (`CTRL`) so Mac muscle memory matches
    /// Windows shortcuts (`Cmd+C` -> `Ctrl+C`).
    #[default]
    SmartMac,
    /// Pass USB HID usage codes through unchanged.
    Raw,
}

impl KeymapMode {
    /// Returns the canonical lowercase string name for this mode.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SmartMac => "smart",
            Self::Raw => "raw",
        }
    }
}

impl Display for KeymapMode {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for KeymapMode {
    type Err = InvalidKeymapMode;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let normalized = s.trim().to_ascii_lowercase();
        match normalized.as_str() {
            "smart" | "smartmac" | "smart_mac" => Ok(Self::SmartMac),
            "raw" => Ok(Self::Raw),
            _ => Err(InvalidKeymapMode(normalized)),
        }
    }
}

/// Translates a Mac USB HID usage code with `mode`.
#[must_use]
pub const fn translate_usage(mode: KeymapMode, usage: u16) -> u16 {
    match mode {
        KeymapMode::Raw => usage,
        KeymapMode::SmartMac => match usage {
            hid::KEY_LGUI => hid::KEY_LCTRL,
            hid::KEY_RGUI => hid::KEY_RCTRL,
            hid::KEY_LCTRL => hid::KEY_LGUI,
            hid::KEY_RCTRL => hid::KEY_RGUI,
            other => other,
        },
    }
}

/// Keyboard scan code sent to Windows `SendInput`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanCode {
    /// Make code without the `E0` prefix.
    pub code: u16,
    /// Whether the key requires `KEYEVENTF_EXTENDEDKEY`.
    pub extended: bool,
}

impl ScanCode {
    const fn standard(code: u16) -> Self {
        Self {
            code,
            extended: false,
        }
    }

    const fn extended(code: u16) -> Self {
        Self {
            code,
            extended: true,
        }
    }
}

/// Maps a macOS virtual keycode (`CGKeyCode`) to a USB HID usage code.
#[must_use]
pub const fn mac_keycode_to_hid(vk: i64) -> Option<u16> {
    let usage = match vk {
        0 => 0x04,
        1 => 0x16,
        2 => 0x07,
        3 => 0x09,
        4 => 0x0b,
        5 => 0x0a,
        6 => 0x1d,
        7 => 0x1b,
        8 => 0x06,
        9 => 0x19,
        11 => 0x05,
        12 => 0x14,
        13 => 0x1a,
        14 => 0x08,
        15 => 0x15,
        16 => 0x1c,
        17 => 0x17,
        18 => 0x1e,
        19 => 0x1f,
        20 => 0x20,
        21 => 0x21,
        22 => 0x23,
        23 => 0x22,
        24 => 0x2e,
        25 => 0x26,
        26 => 0x24,
        27 => 0x2d,
        28 => 0x25,
        29 => 0x27,
        30 => 0x30,
        31 => 0x12,
        32 => 0x18,
        33 => 0x2f,
        34 => 0x0c,
        35 => 0x13,
        36 => 0x28,
        37 => 0x0f,
        38 => 0x0d,
        39 => 0x34,
        40 => 0x0e,
        41 => 0x33,
        42 => 0x31,
        43 => 0x36,
        44 => 0x38,
        45 => 0x11,
        46 => 0x10,
        47 => 0x37,
        48 => 0x2b,
        49 => 0x2c,
        50 => 0x35,
        51 => 0x2a,
        53 => 0x29,
        96 => 0x3e,
        97 => 0x3f,
        98 => 0x40,
        99 => 0x3c,
        100 => 0x41,
        101 => 0x42,
        103 => 0x44,
        109 => 0x43,
        111 => 0x45,
        115 => 0x4a,
        116 => 0x4b,
        117 => 0x4c,
        118 => 0x3d,
        119 => 0x4d,
        120 => 0x3b,
        121 => 0x4e,
        122 => 0x3a,
        123 => 0x50,
        124 => 0x4f,
        125 => 0x51,
        126 => 0x52,
        _ => return None,
    };
    Some(usage)
}

/// Maps a USB HID usage code to a Windows keyboard [`ScanCode`].
#[must_use]
pub const fn hid_to_ps2_scancode(hid: u16) -> Option<ScanCode> {
    let scan = match hid {
        0x04 => ScanCode::standard(0x1e),
        0x05 => ScanCode::standard(0x30),
        0x06 => ScanCode::standard(0x2e),
        0x07 => ScanCode::standard(0x20),
        0x08 => ScanCode::standard(0x12),
        0x09 => ScanCode::standard(0x21),
        0x0a => ScanCode::standard(0x22),
        0x0b => ScanCode::standard(0x23),
        0x0c => ScanCode::standard(0x17),
        0x0d => ScanCode::standard(0x24),
        0x0e => ScanCode::standard(0x25),
        0x0f => ScanCode::standard(0x26),
        0x10 => ScanCode::standard(0x32),
        0x11 => ScanCode::standard(0x31),
        0x12 => ScanCode::standard(0x18),
        0x13 => ScanCode::standard(0x19),
        0x14 => ScanCode::standard(0x10),
        0x15 => ScanCode::standard(0x13),
        0x16 => ScanCode::standard(0x1f),
        0x17 => ScanCode::standard(0x14),
        0x18 => ScanCode::standard(0x16),
        0x19 => ScanCode::standard(0x2f),
        0x1a => ScanCode::standard(0x11),
        0x1b => ScanCode::standard(0x2d),
        0x1c => ScanCode::standard(0x15),
        0x1d => ScanCode::standard(0x2c),
        0x1e => ScanCode::standard(0x02),
        0x1f => ScanCode::standard(0x03),
        0x20 => ScanCode::standard(0x04),
        0x21 => ScanCode::standard(0x05),
        0x22 => ScanCode::standard(0x06),
        0x23 => ScanCode::standard(0x07),
        0x24 => ScanCode::standard(0x08),
        0x25 => ScanCode::standard(0x09),
        0x26 => ScanCode::standard(0x0a),
        0x27 => ScanCode::standard(0x0b),
        0x28 => ScanCode::standard(0x1c),
        0x29 => ScanCode::standard(0x01),
        0x2a => ScanCode::standard(0x0e),
        0x2b => ScanCode::standard(0x0f),
        0x2c => ScanCode::standard(0x39),
        0x2d => ScanCode::standard(0x0c),
        0x2e => ScanCode::standard(0x0d),
        0x2f => ScanCode::standard(0x1a),
        0x30 => ScanCode::standard(0x1b),
        0x31 => ScanCode::standard(0x2b),
        0x33 => ScanCode::standard(0x27),
        0x34 => ScanCode::standard(0x28),
        0x35 => ScanCode::standard(0x29),
        0x36 => ScanCode::standard(0x33),
        0x37 => ScanCode::standard(0x34),
        0x38 => ScanCode::standard(0x35),
        0x39 => ScanCode::standard(0x3a),
        0x3a => ScanCode::standard(0x3b),
        0x3b => ScanCode::standard(0x3c),
        0x3c => ScanCode::standard(0x3d),
        0x3d => ScanCode::standard(0x3e),
        0x3e => ScanCode::standard(0x3f),
        0x3f => ScanCode::standard(0x40),
        0x40 => ScanCode::standard(0x41),
        0x41 => ScanCode::standard(0x42),
        0x42 => ScanCode::standard(0x43),
        0x43 => ScanCode::standard(0x44),
        0x44 => ScanCode::standard(0x57),
        0x45 => ScanCode::standard(0x58),
        0x4a => ScanCode::extended(0x47),
        0x4b => ScanCode::extended(0x49),
        0x4c => ScanCode::extended(0x53),
        0x4d => ScanCode::extended(0x4f),
        0x4e => ScanCode::extended(0x51),
        0x4f => ScanCode::extended(0x4d),
        0x50 => ScanCode::extended(0x4b),
        0x51 => ScanCode::extended(0x50),
        0x52 => ScanCode::extended(0x48),
        0xe0 => ScanCode::standard(0x1d),
        0xe1 => ScanCode::standard(0x2a),
        0xe2 => ScanCode::standard(0x38),
        0xe3 => ScanCode::extended(0x5b),
        0xe4 => ScanCode::extended(0x1d),
        0xe5 => ScanCode::standard(0x36),
        0xe6 => ScanCode::extended(0x38),
        0xe7 => ScanCode::extended(0x5c),
        _ => return None,
    };
    Some(scan)
}
