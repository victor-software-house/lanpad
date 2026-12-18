//! Clipboard message format, format sets, and text or image helpers.

use core::fmt::{Display, Formatter, Result as FmtResult};

/// Maximum clipboard payload size in bytes (32 MiB).
pub const MAX_CLIPBOARD_BYTES: usize = 32 * 1024 * 1024;

const WIRE_MAGIC: &[u8; 4] = b"LPCL";
const WIRE_VERSION: u8 = 2;

const KIND_OFFER: u8 = 1;
const KIND_REQUEST: u8 = 2;
const KIND_RESPONSE: u8 = 3;
const KIND_NOT_FOUND: u8 = 4;

const FORMAT_TEXT: u8 = 1;
const FORMAT_HTML: u8 = 2;
const FORMAT_RTF: u8 = 3;
const FORMAT_IMAGE: u8 = 4;

const FLAG_CONCEALED: u8 = 0x80;
const OFFER_LEN: usize = 16;
const REQUEST_LEN: usize = 15;
const RESPONSE_HEADER_LEN: usize = 19;

/// Universal clipboard content format exchanged between Mac and Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ClipboardFormat {
    /// Plain text encoded as UTF-8 with line-feed endings.
    Text,
    /// Hypertext fragment encoded as UTF-8.
    Html,
    /// Rich Text Format document bytes.
    Rtf,
    /// Lossless raster image payload encoded as `PNG` in transit.
    Image,
}

impl ClipboardFormat {
    /// Returns the single-bit mask for this format in [`ClipboardFormatSet`].
    #[must_use]
    pub const fn mask(self) -> ClipboardFormatSet {
        match self {
            Self::Text => ClipboardFormatSet::TEXT,
            Self::Html => ClipboardFormatSet::HTML,
            Self::Rtf => ClipboardFormatSet::RTF,
            Self::Image => ClipboardFormatSet::IMAGE,
        }
    }

    const fn tag(self) -> u8 {
        match self {
            Self::Text => FORMAT_TEXT,
            Self::Html => FORMAT_HTML,
            Self::Rtf => FORMAT_RTF,
            Self::Image => FORMAT_IMAGE,
        }
    }

    const fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            FORMAT_TEXT => Some(Self::Text),
            FORMAT_HTML => Some(Self::Html),
            FORMAT_RTF => Some(Self::Rtf),
            FORMAT_IMAGE => Some(Self::Image),
            _ => None,
        }
    }
}

impl Display for ClipboardFormat {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        match self {
            Self::Text => f.write_str("text"),
            Self::Html => f.write_str("html"),
            Self::Rtf => f.write_str("rtf"),
            Self::Image => f.write_str("image"),
        }
    }
}

/// Bitmask of universal clipboard formats available on a peer's clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClipboardFormatSet(u8);

impl ClipboardFormatSet {
    /// No supported formats available.
    pub const EMPTY: Self = Self(0);
    /// Plain text format bit.
    pub const TEXT: Self = Self(1 << 0);
    /// Hypertext format bit.
    pub const HTML: Self = Self(1 << 1);
    /// Rich Text Format bit.
    pub const RTF: Self = Self(1 << 2);
    /// Image format bit.
    pub const IMAGE: Self = Self(1 << 3);

    const ALL_MASK: u8 = Self::TEXT.0 | Self::HTML.0 | Self::RTF.0 | Self::IMAGE.0;

    /// Constructs a set from raw bits, rejecting reserved bits.
    #[must_use]
    pub const fn from_bits(bits: u8) -> Option<Self> {
        if bits & !Self::ALL_MASK == 0 { Some(Self(bits)) } else { None }
    }

    /// Returns the raw bitmask value.
    #[must_use]
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Returns `true` when no formats are set.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Returns `true` when `format` is present in the set.
    #[must_use]
    pub const fn contains(self, format: ClipboardFormat) -> bool {
        (self.0 & format.mask().0) != 0
    }

    /// Adds `format` to the set.
    pub const fn insert(&mut self, format: ClipboardFormat) {
        self.0 |= format.mask().0;
    }

    /// Returns every present format in canonical priority order.
    #[must_use]
    pub fn to_vec(self) -> Vec<ClipboardFormat> {
        let mut out = Vec::new();
        for format in [
            ClipboardFormat::Image,
            ClipboardFormat::Html,
            ClipboardFormat::Rtf,
            ClipboardFormat::Text,
        ] {
            if self.contains(format) {
                out.push(format);
            }
        }
        out
    }
}

/// Sensitivity marker copied from the source system clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardSensitivity {
    /// Regular user clipboard content.
    Normal,
    /// Concealed secret from a password manager.
    Concealed,
}

/// Metadata announcing available formats without payload bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClipboardOffer {
    /// Monotonic source clipboard generation.
    pub generation: u64,
    /// Formats available to fetch on demand.
    pub formats: ClipboardFormatSet,
    /// Privacy classification.
    pub sensitivity: ClipboardSensitivity,
}

/// Delayed clipboard message carried over bulk streams.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardMessage {
    /// Announces that a peer's clipboard changed and lists available formats.
    Offer(ClipboardOffer),
    /// Requests a specific format for `generation` when the local user pastes.
    Request {
        /// Target offer generation.
        generation: u64,
        /// Format requested by the pasting application.
        format: ClipboardFormat,
    },
    /// Delivers rendered payload bytes in reply to a [`Self::Request`].
    Response {
        /// Matching offer generation.
        generation: u64,
        /// Rendered format.
        format: ClipboardFormat,
        /// Raw format payload bytes.
        data: Vec<u8>,
    },
    /// Signals that `format` is missing for `generation`.
    NotFound {
        /// Requested offer generation.
        generation: u64,
        /// Unavailable format.
        format: ClipboardFormat,
    },
}

/// Encodes `message` into the `LPCL` v2 message format.
#[must_use]
pub fn encode_message(message: &ClipboardMessage) -> Vec<u8> {
    match message {
        ClipboardMessage::Offer(offer) => {
            let mut out = Vec::with_capacity(OFFER_LEN);
            out.extend_from_slice(WIRE_MAGIC);
            out.push(WIRE_VERSION);
            out.push(KIND_OFFER);
            out.extend_from_slice(&offer.generation.to_be_bytes());
            out.push(offer.formats.bits());
            let flags = if offer.sensitivity == ClipboardSensitivity::Concealed {
                FLAG_CONCEALED
            } else {
                0
            };
            out.push(flags);
            out
        }
        ClipboardMessage::Request { generation, format } => {
            encode_control_tag(KIND_REQUEST, *generation, *format)
        }
        ClipboardMessage::NotFound { generation, format } => {
            encode_control_tag(KIND_NOT_FOUND, *generation, *format)
        }
        ClipboardMessage::Response {
            generation,
            format,
            data,
        } => {
            let payload_len = u32::try_from(data.len()).unwrap_or(u32::MAX);
            let mut out = Vec::with_capacity(RESPONSE_HEADER_LEN.saturating_add(data.len()));
            out.extend_from_slice(WIRE_MAGIC);
            out.push(WIRE_VERSION);
            out.push(KIND_RESPONSE);
            out.extend_from_slice(&generation.to_be_bytes());
            out.push(format.tag());
            out.extend_from_slice(&payload_len.to_be_bytes());
            out.extend_from_slice(data);
            out
        }
    }
}

fn encode_control_tag(kind: u8, generation: u64, format: ClipboardFormat) -> Vec<u8> {
    let mut out = Vec::with_capacity(REQUEST_LEN);
    out.extend_from_slice(WIRE_MAGIC);
    out.push(WIRE_VERSION);
    out.push(kind);
    out.extend_from_slice(&generation.to_be_bytes());
    out.push(format.tag());
    out
}

/// Decodes an `LPCL` v2 frame into a [`ClipboardMessage`].
#[must_use]
pub fn decode_message(raw: &[u8]) -> Option<ClipboardMessage> {
    if raw.len() < REQUEST_LEN || raw.len() > MAX_CLIPBOARD_BYTES {
        return None;
    }
    if &raw[0..4] != WIRE_MAGIC || raw[4] != WIRE_VERSION {
        return None;
    }
    let kind = raw[5];
    let generation = u64::from_be_bytes(raw[6..14].try_into().ok()?);
    match kind {
        KIND_OFFER => {
            if raw.len() != OFFER_LEN {
                return None;
            }
            let formats = ClipboardFormatSet::from_bits(raw[14])?;
            if formats.is_empty() {
                return None;
            }
            let flags = raw[15];
            if flags & !FLAG_CONCEALED != 0 {
                return None;
            }
            let sensitivity = if (flags & FLAG_CONCEALED) != 0 {
                ClipboardSensitivity::Concealed
            } else {
                ClipboardSensitivity::Normal
            };
            Some(ClipboardMessage::Offer(ClipboardOffer {
                generation,
                formats,
                sensitivity,
            }))
        }
        KIND_REQUEST => {
            if raw.len() != REQUEST_LEN {
                return None;
            }
            let format = ClipboardFormat::from_tag(raw[14])?;
            Some(ClipboardMessage::Request { generation, format })
        }
        KIND_NOT_FOUND => {
            if raw.len() != REQUEST_LEN {
                return None;
            }
            let format = ClipboardFormat::from_tag(raw[14])?;
            Some(ClipboardMessage::NotFound { generation, format })
        }
        KIND_RESPONSE => {
            if raw.len() < RESPONSE_HEADER_LEN {
                return None;
            }
            let format = ClipboardFormat::from_tag(raw[14])?;
            let declared_len =
                usize::try_from(u32::from_be_bytes(raw[15..19].try_into().ok()?)).ok()?;
            let body = &raw[RESPONSE_HEADER_LEN..];
            if body.len() != declared_len {
                return None;
            }
            Some(ClipboardMessage::Response {
                generation,
                format,
                data: body.to_vec(),
            })
        }
        _ => None,
    }
}

/// Normalizes carriage returns to line feeds for cross-system matching.
#[must_use]
pub fn normalize_to_lf(input: &str) -> String {
    input.replace("\r\n", "\n").replace('\r', "\n")
}

/// Converts line-feed endings to Windows carriage-return line-feed endings.
#[must_use]
pub fn lf_to_crlf(input: &str) -> String {
    input.replace('\n', "\r\n")
}

/// Wraps a fragment in the Windows clipboard markup header.
#[must_use]
pub fn wrap_windows_html_format(html_utf8: &str) -> Vec<u8> {
    const HEADER_LEN: usize = 97;
    const PREFIX: &str = "<html><body><!--StartFragment-->";
    const SUFFIX: &str = "<!--EndFragment--></body></html>";
    let start_html = HEADER_LEN;
    let start_frag = start_html.saturating_add(PREFIX.len());
    let end_frag = start_frag.saturating_add(html_utf8.len());
    let end_html = end_frag.saturating_add(SUFFIX.len());
    let header = format!(
        "Version:0.9\r\nStartHTML:{start_html:08}\r\nEndHTML:{end_html:08}\r\nStartFragment:{start_frag:08}\r\nEndFragment:{end_frag:08}\r\n"
    );
    let total = header
        .len()
        .saturating_add(PREFIX.len())
        .saturating_add(html_utf8.len())
        .saturating_add(SUFFIX.len())
        .saturating_add(1);
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(PREFIX.as_bytes());
    out.extend_from_slice(html_utf8.as_bytes());
    out.extend_from_slice(SUFFIX.as_bytes());
    out.push(0);
    out
}

/// Extracts the body fragment from a Windows clipboard markup payload.
#[must_use]
pub fn unwrap_windows_html_format(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    let trimmed = text.trim_end_matches('\0');
    if let (Some(start), Some(end)) = (
        trimmed.find("<!--StartFragment-->"),
        trimmed.find("<!--EndFragment-->"),
    ) {
        let body_start = start.saturating_add("<!--StartFragment-->".len());
        if body_start <= end {
            return normalize_to_lf(&trimmed[body_start..end]);
        }
    }
    normalize_to_lf(trimmed)
}

/// Encodes an uncompressed 24-bit or 32-bit Windows bitmap as a lossless image.
#[must_use]
pub fn cf_dib_to_png(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() < 40 {
        return None;
    }
    let header_size = usize::try_from(u32::from_le_bytes(dib[0..4].try_into().ok()?)).ok()?;
    if header_size < 40 || dib.len() < header_size {
        return None;
    }
    let width_i32 = i32::from_le_bytes(dib[4..8].try_into().ok()?);
    let height_i32 = i32::from_le_bytes(dib[8..12].try_into().ok()?);
    let bit_count = u16::from_le_bytes(dib[14..16].try_into().ok()?);
    let compression = u32::from_le_bytes(dib[16..20].try_into().ok()?);

    if (bit_count != 24 && bit_count != 32) || (compression != 0 && compression != 3) {
        return None;
    }
    let width = usize::try_from(width_i32).ok()?;
    let top_down = height_i32 < 0;
    let height = usize::try_from(height_i32.unsigned_abs()).ok()?;
    if width == 0 || height == 0 || width > 8_192 || height > 8_192 {
        return None;
    }

    let mask_offset = if compression == 3 && header_size == 40 { 12 } else { 0 };
    let pixel_offset = header_size.checked_add(mask_offset)?;
    let bpp = usize::from(bit_count / 8);
    let src_stride = (width.checked_mul(bpp)?.checked_add(3)?) & !3;
    let required = pixel_offset.checked_add(src_stride.checked_mul(height)?)?;
    if dib.len() < required {
        return None;
    }

    let raw_row_len = width.checked_mul(4)?.checked_add(1)?;
    let raw_len = raw_row_len.checked_mul(height)?;
    if raw_len > MAX_CLIPBOARD_BYTES {
        return None;
    }

    let use_source_alpha = bpp == 4
        && (0..height).any(|y| {
            let src_row = if top_down { y } else { height - 1 - y };
            let row_start = pixel_offset + src_row * src_stride;
            (0..width).any(|x| dib.get(row_start + x * bpp + 3).copied().unwrap_or(0) != 0)
        });

    let mut scanlines = Vec::with_capacity(raw_len);
    for y in 0..height {
        scanlines.push(0_u8);
        let src_row = if top_down { y } else { height - 1 - y };
        let row_start = pixel_offset + src_row * src_stride;
        for x in 0..width {
            let idx = row_start + x * bpp;
            let b = *dib.get(idx)?;
            let g = *dib.get(idx + 1)?;
            let r = *dib.get(idx + 2)?;
            let a = if use_source_alpha { *dib.get(idx + 3)? } else { 255 };
            scanlines.extend_from_slice(&[r, g, b, a]);
        }
    }

    encode_rgba_png(
        u32::try_from(width).ok()?,
        u32::try_from(height).ok()?,
        &scanlines,
    )
}

fn encode_rgba_png(width: u32, height: u32, scanlines: &[u8]) -> Option<Vec<u8>> {
    let zlib = wrap_stored_zlib(scanlines);
    let mut out = Vec::with_capacity(zlib.len().saturating_add(64));
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);

    let mut ihdr = [0_u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8;
    ihdr[9] = 6;
    append_png_chunk(&mut out, *b"IHDR", &ihdr)?;
    append_png_chunk(&mut out, *b"IDAT", &zlib)?;
    append_png_chunk(&mut out, *b"IEND", &[])?;
    Some(out)
}

fn wrap_stored_zlib(data: &[u8]) -> Vec<u8> {
    const BLOCK_MAX: usize = 65_535;
    let block_count = data.len().div_ceil(BLOCK_MAX).max(1);
    let mut out = Vec::with_capacity(data.len().saturating_add(block_count * 5 + 6));
    out.extend_from_slice(&[0x78, 0x01]);

    if data.is_empty() {
        out.push(0x01);
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&(!0_u16).to_le_bytes());
    } else {
        let mut offset = 0;
        while offset < data.len() {
            let end = offset.saturating_add(BLOCK_MAX).min(data.len());
            let chunk = &data[offset..end];
            let is_last = end == data.len();
            let len = u16::try_from(chunk.len()).unwrap_or(u16::MAX);
            out.push(u8::from(is_last));
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&(!len).to_le_bytes());
            out.extend_from_slice(chunk);
            offset = end;
        }
    }

    let adler = adler32(data);
    out.extend_from_slice(&adler.to_be_bytes());
    out
}

fn append_png_chunk(out: &mut Vec<u8>, tag: [u8; 4], body: &[u8]) -> Option<()> {
    let len = u32::try_from(body.len()).ok()?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&tag);
    out.extend_from_slice(body);
    let crc = crc32(&tag, body);
    out.extend_from_slice(&crc.to_be_bytes());
    Some(())
}

fn adler32(bytes: &[u8]) -> u32 {
    const MOD: u32 = 65_521;
    const NMAX: usize = 5_552;
    let mut s1: u32 = 1;
    let mut s2: u32 = 0;
    for chunk in bytes.chunks(NMAX) {
        for &b in chunk {
            s1 = s1.wrapping_add(u32::from(b));
            s2 = s2.wrapping_add(s1);
        }
        s1 %= MOD;
        s2 %= MOD;
    }
    (s2 << 16) | s1
}

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0_u32; 256];
    let mut i = 0;
    while i < 256 {
        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            reason = "loop index i is strictly in 0..256"
        )]
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if (c & 1) != 0 { (c >> 1) ^ 0xedb8_8320 } else { c >> 1 };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

fn crc32(tag: &[u8; 4], body: &[u8]) -> u32 {
    let mut crc: u32 = 0xffff_ffff;
    for &byte in tag.iter().chain(body.iter()) {
        let low = (crc ^ u32::from(byte)) & 0xff;
        let idx = usize::try_from(low).unwrap_or(0);
        crc = CRC32_TABLE[idx] ^ (crc >> 8);
    }
    !crc
}
