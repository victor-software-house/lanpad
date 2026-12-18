//! Clipboard sync codec, echo tracking, and platform adapters.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

/// Maximum clipboard payload size in bytes (32 MiB).
pub const MAX_CLIPBOARD_BYTES: usize = 32 * 1024 * 1024;

const WIRE_MAGIC: &[u8; 4] = b"LPCL";
const WIRE_VERSION: u8 = 1;
const WIRE_HEADER_LEN: usize = 10;
const FLAG_CONCEALED: u8 = 0x80;
const FLAG_FORMAT_MASK: u8 = 0x0f;

/// Format of a clipboard payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardFormat {
    /// Plain text encoded as UTF-8 with line-feed endings.
    Text,
    /// Hypertext fragment encoded as UTF-8.
    Html,
    /// Image bytes encoded as `PNG`.
    Png,
}

/// Sensitivity marker copied from the source system clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardSensitivity {
    /// Regular user clipboard content.
    Normal,
    /// Concealed secret from a password manager.
    Concealed,
}

/// Normalized clipboard item exchanged between Mac and Windows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardPayload {
    /// Content format.
    pub format: ClipboardFormat,
    /// Raw payload bytes.
    pub data: Vec<u8>,
    /// Privacy classification.
    pub sensitivity: ClipboardSensitivity,
}

/// Encodes `payload` into the bulk-stream message format.
#[must_use]
pub fn encode_payload(payload: &ClipboardPayload) -> Vec<u8> {
    let format_tag: u8 = match payload.format {
        ClipboardFormat::Text => 1,
        ClipboardFormat::Html => 2,
        ClipboardFormat::Png => 3,
    };
    let flags = if payload.sensitivity == ClipboardSensitivity::Concealed {
        format_tag | FLAG_CONCEALED
    } else {
        format_tag
    };
    let payload_len = u32::try_from(payload.data.len()).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(WIRE_HEADER_LEN.saturating_add(payload.data.len()));
    out.extend_from_slice(WIRE_MAGIC);
    out.push(WIRE_VERSION);
    out.push(flags);
    out.extend_from_slice(&payload_len.to_be_bytes());
    out.extend_from_slice(&payload.data);
    out
}

/// Decodes a bulk-stream wire frame into a [`ClipboardPayload`].
#[must_use]
pub fn decode_payload(raw: &[u8]) -> Option<ClipboardPayload> {
    if raw.len() < WIRE_HEADER_LEN || raw.len() > MAX_CLIPBOARD_BYTES {
        return None;
    }
    if &raw[0..4] != WIRE_MAGIC || raw[4] != WIRE_VERSION {
        return None;
    }
    let flags = raw[5];
    let declared_len = usize::try_from(u32::from_be_bytes(raw[6..10].try_into().ok()?)).ok()?;
    let body = &raw[WIRE_HEADER_LEN..];
    if body.len() != declared_len {
        return None;
    }
    let format = match flags & FLAG_FORMAT_MASK {
        1 => ClipboardFormat::Text,
        2 => ClipboardFormat::Html,
        3 => ClipboardFormat::Png,
        _ => return None,
    };
    let sensitivity = if (flags & FLAG_CONCEALED) != 0 {
        ClipboardSensitivity::Concealed
    } else {
        ClipboardSensitivity::Normal
    };
    Some(ClipboardPayload {
        format,
        data: body.to_vec(),
        sensitivity,
    })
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

/// Computes a 64-bit hash of `(format, data)` to suppress echo loops.
#[must_use]
pub fn payload_fingerprint(format: ClipboardFormat, data: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let tag: u8 = match format {
        ClipboardFormat::Text => 1,
        ClipboardFormat::Html => 2,
        ClipboardFormat::Png => 3,
    };
    hash ^= u64::from(tag);
    hash = hash.wrapping_mul(0x0100_0000_01b3);
    for &b in data {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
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

/// Stateful tracker that deduplicates clipboard changes and suppresses echoes.
#[derive(Debug, Default)]
pub struct ClipboardTracker {
    last_seq: u64,
    last_fingerprint: Option<u64>,
}

impl ClipboardTracker {
    /// Creates a tracker initialized with the current sequence counter `seq`.
    #[must_use]
    pub const fn new(seq: u64) -> Self {
        Self {
            last_seq: seq,
            last_fingerprint: None,
        }
    }

    /// Accepts a local change when `seq` advanced and `payload` is new.
    pub fn accept_local(&mut self, seq: u64, payload: ClipboardPayload) -> Option<Vec<u8>> {
        if seq == self.last_seq {
            return None;
        }
        self.last_seq = seq;
        if payload.data.len().saturating_add(WIRE_HEADER_LEN) > MAX_CLIPBOARD_BYTES {
            return None;
        }
        let fp = payload_fingerprint(payload.format, &payload.data);
        if self.last_fingerprint == Some(fp) {
            return None;
        }
        self.last_fingerprint = Some(fp);
        Some(encode_payload(&payload))
    }

    /// Checks whether a remote payload should be written locally.
    #[must_use]
    pub fn should_apply_remote(&self, payload: &ClipboardPayload) -> bool {
        if payload.data.len().saturating_add(WIRE_HEADER_LEN) > MAX_CLIPBOARD_BYTES {
            return false;
        }
        let fp = payload_fingerprint(payload.format, &payload.data);
        self.last_fingerprint != Some(fp)
    }

    /// Records a successfully applied remote payload and its resulting `seq`.
    pub fn record_remote_applied(&mut self, payload: &ClipboardPayload, seq: u64) {
        self.last_fingerprint = Some(payload_fingerprint(payload.format, &payload.data));
        self.last_seq = seq;
    }
}

/// System clipboard watcher for Mac and Windows.
#[derive(Debug)]
pub struct ClipboardWatcher {
    tracker: ClipboardTracker,
}

impl Default for ClipboardWatcher {
    fn default() -> Self {
        Self::new()
    }
}

/// Outcome of attempting to read the local system clipboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardRead {
    /// Read a supported clipboard item.
    Ready(ClipboardPayload),
    /// Clipboard opened cleanly, but contains no supported format.
    Unsupported,
    /// Clipboard could not be opened right now; retry on the next poll.
    Busy,
}

impl ClipboardWatcher {
    /// Creates a watcher synced to the current system clipboard counter.
    #[must_use]
    pub fn new() -> Self {
        Self {
            tracker: ClipboardTracker::new(os_sequence_number()),
        }
    }

    /// Polls the system clipboard and returns encoded bytes on local changes.
    pub fn poll_encoded(&mut self) -> Option<Vec<u8>> {
        self.poll_with(os_sequence_number(), os_read_clipboard)
    }

    /// Polls using an explicit sequence counter and reader callback.
    pub fn poll_with(&mut self, seq: u64, read: impl FnOnce() -> ClipboardRead) -> Option<Vec<u8>> {
        if seq == self.tracker.last_seq {
            return None;
        }
        match read() {
            ClipboardRead::Ready(payload) => self.tracker.accept_local(seq, payload),
            ClipboardRead::Unsupported => {
                self.tracker.last_seq = seq;
                None
            }
            ClipboardRead::Busy => None,
        }
    }

    /// Decodes and writes a remote clipboard payload to the system clipboard.
    pub fn apply_encoded(&mut self, raw: &[u8]) {
        let Some(payload) = decode_payload(raw) else {
            return;
        };
        if !self.tracker.should_apply_remote(&payload) {
            return;
        }
        if os_write_clipboard(&payload) {
            self.tracker
                .record_remote_applied(&payload, os_sequence_number());
        }
    }
}

fn os_sequence_number() -> u64 {
    #[cfg(target_os = "macos")]
    {
        macos::sequence_number()
    }
    #[cfg(target_os = "windows")]
    {
        windows::sequence_number()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        0
    }
}

fn os_read_clipboard() -> ClipboardRead {
    #[cfg(target_os = "macos")]
    {
        macos::read_clipboard()
    }
    #[cfg(target_os = "windows")]
    {
        windows::read_clipboard()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        ClipboardRead::Unsupported
    }
}

fn os_write_clipboard(payload: &ClipboardPayload) -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::write_clipboard(payload)
    }
    #[cfg(target_os = "windows")]
    {
        windows::write_clipboard(payload)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = payload;
        false
    }
}
