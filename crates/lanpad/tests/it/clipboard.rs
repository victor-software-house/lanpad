use lanpad::clipboard::{
    ClipboardFormat, ClipboardPayload, ClipboardRead, ClipboardSensitivity, ClipboardTracker,
    ClipboardWatcher, MAX_CLIPBOARD_BYTES, cf_dib_to_png, decode_payload, encode_payload,
    lf_to_crlf, normalize_to_lf, payload_fingerprint, unwrap_windows_html_format,
    wrap_windows_html_format,
};

fn build_test_dib(width: i32, height: i32, bit_count: u16, compression: u32) -> Vec<u8> {
    let abs_w = usize::try_from(width.max(0)).unwrap_or(0);
    let abs_h = usize::try_from(height.unsigned_abs()).unwrap_or(0);
    let bpp = usize::from(bit_count / 8);
    let stride = (abs_w * bpp + 3) & !3;
    let mut dib = Vec::with_capacity(40 + 12 + stride * abs_h);
    dib.extend_from_slice(&40_u32.to_le_bytes());
    dib.extend_from_slice(&width.to_le_bytes());
    dib.extend_from_slice(&height.to_le_bytes());
    dib.extend_from_slice(&1_u16.to_le_bytes());
    dib.extend_from_slice(&bit_count.to_le_bytes());
    dib.extend_from_slice(&compression.to_le_bytes());
    dib.extend_from_slice(&0_u32.to_le_bytes());
    dib.extend_from_slice(&0_i32.to_le_bytes());
    dib.extend_from_slice(&0_i32.to_le_bytes());
    dib.extend_from_slice(&0_u32.to_le_bytes());
    dib.extend_from_slice(&0_u32.to_le_bytes());
    if compression == 3 {
        dib.extend_from_slice(&[0_u8; 12]);
    }
    for row in 0..abs_h {
        let mut line = vec![0_u8; stride];
        for col in 0..abs_w {
            let base = col * bpp;
            line[base] = u8::try_from((row * 30 + col * 10) % 256).unwrap_or(0);
            if bpp >= 2 {
                line[base + 1] = 0x80;
            }
            if bpp >= 3 {
                line[base + 2] = 0xff;
            }
            if bpp == 4 {
                line[base + 3] = 0xfe;
            }
        }
        dib.extend_from_slice(&line);
    }
    dib
}

#[test]
fn wire_codec_round_trips_formats_and_rejects_bad_frames() {
    let text = ClipboardPayload {
        format: ClipboardFormat::Text,
        data: b"hello\nworld".to_vec(),
        sensitivity: ClipboardSensitivity::Normal,
    };
    let html = ClipboardPayload {
        format: ClipboardFormat::Html,
        data: b"<b>hi</b>".to_vec(),
        sensitivity: ClipboardSensitivity::Normal,
    };
    let png = ClipboardPayload {
        format: ClipboardFormat::Png,
        data: vec![0x89, b'P', b'N', b'G'],
        sensitivity: ClipboardSensitivity::Concealed,
    };

    assert_eq!(decode_payload(&encode_payload(&text)), Some(text));
    assert_eq!(decode_payload(&encode_payload(&html)), Some(html));
    assert_eq!(decode_payload(&encode_payload(&png)), Some(png));

    assert_eq!(decode_payload(b"short"), None);
    assert_eq!(decode_payload(b"XXXX\x01\x01\x00\x00\x00\x02ok"), None);
    assert_eq!(decode_payload(b"LPCL\x02\x01\x00\x00\x00\x02ok"), None);
    assert_eq!(decode_payload(b"LPCL\x01\x09\x00\x00\x00\x02ok"), None);
    assert_eq!(decode_payload(b"LPCL\x01\x01\x00\x00\x00\x05ok"), None);
}

#[test]
fn line_endings_html_wrapping_and_fingerprints_work() {
    assert_eq!(normalize_to_lf("a\r\nb\rc\n"), "a\nb\nc\n");
    assert_eq!(lf_to_crlf("a\nb\n"), "a\r\nb\r\n");

    let wrapped = wrap_windows_html_format("<p>one</p>\r\n<p>two</p>");
    assert_eq!(
        unwrap_windows_html_format(&wrapped),
        "<p>one</p>\n<p>two</p>"
    );
    assert_eq!(
        unwrap_windows_html_format(b"plain\r\nhtml\0"),
        "plain\nhtml"
    );

    let fp_text = payload_fingerprint(ClipboardFormat::Text, b"abc");
    let fp_html = payload_fingerprint(ClipboardFormat::Html, b"abc");
    let fp_png = payload_fingerprint(ClipboardFormat::Png, b"abc");
    assert_ne!(fp_text, fp_html);
    assert_ne!(fp_html, fp_png);
    assert_ne!(fp_text, fp_png);
}

#[test]
fn cf_dib_to_png_encodes_valid_png_chunks_and_rejects_invalid_headers() {
    let dib24 = build_test_dib(2, 2, 24, 0);
    let png24 = cf_dib_to_png(&dib24);
    assert!(png24.is_some());
    if let Some(bytes) = png24 {
        assert_eq!(
            &bytes[0..8],
            &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]
        );
        assert_eq!(&bytes[12..16], b"IHDR");
        assert_eq!(&bytes[16..20], &2_u32.to_be_bytes());
        assert_eq!(&bytes[20..24], &2_u32.to_be_bytes());
        assert_eq!(&bytes[bytes.len() - 8..bytes.len() - 4], b"IEND");
    }

    let dib32_top_down = build_test_dib(3, -2, 32, 3);
    assert!(cf_dib_to_png(&dib32_top_down).is_some());

    let mut dib32_bi_rgb_zero_alpha = build_test_dib(1, 1, 32, 0);
    let last_idx = dib32_bi_rgb_zero_alpha.len() - 1;
    dib32_bi_rgb_zero_alpha[last_idx] = 0;
    let png_opaque = cf_dib_to_png(&dib32_bi_rgb_zero_alpha);
    assert!(png_opaque.is_some());
    if let Some(bytes) = png_opaque {
        // First pixel alpha byte sits at offset 49 + 3 in the image chunk.
        assert_eq!(bytes[49 + 3], 255);
    }

    let dib32_bi_rgb_alpha = build_test_dib(1, 1, 32, 0);
    let png_alpha = cf_dib_to_png(&dib32_bi_rgb_alpha);
    assert!(png_alpha.is_some());
    if let Some(bytes) = png_alpha {
        // Non-zero source alpha in 32-bit BI_RGB is preserved.
        assert_eq!(bytes[49 + 3], 0xfe);
    }

    assert_eq!(cf_dib_to_png(&[0_u8; 10]), None);
    assert_eq!(cf_dib_to_png(&build_test_dib(0, 2, 24, 0)), None);
    assert_eq!(cf_dib_to_png(&build_test_dib(2, 2, 16, 0)), None);
    assert_eq!(cf_dib_to_png(&build_test_dib(2, 2, 24, 1)), None);
    assert_eq!(cf_dib_to_png(&dib24[..dib24.len() - 1]), None);
}

#[test]
fn tracker_and_watcher_deduplicate_and_suppress_echoes() {
    let mut tracker = ClipboardTracker::new(5);
    let item = ClipboardPayload {
        format: ClipboardFormat::Text,
        data: b"secret".to_vec(),
        sensitivity: ClipboardSensitivity::Concealed,
    };

    assert_eq!(tracker.accept_local(5, item.clone()), None);
    let encoded = tracker.accept_local(6, item.clone());
    assert!(encoded.is_some());
    assert_eq!(tracker.accept_local(7, item.clone()), None);
    assert!(!tracker.should_apply_remote(&item));

    let remote = ClipboardPayload {
        format: ClipboardFormat::Text,
        data: b"from-peer".to_vec(),
        sensitivity: ClipboardSensitivity::Normal,
    };
    assert!(tracker.should_apply_remote(&remote));
    tracker.record_remote_applied(&remote, 10);
    assert_eq!(tracker.accept_local(10, remote.clone()), None);
    assert_eq!(tracker.accept_local(11, remote), None);

    let oversized = ClipboardPayload {
        format: ClipboardFormat::Png,
        data: vec![0_u8; MAX_CLIPBOARD_BYTES - 9],
        sensitivity: ClipboardSensitivity::Normal,
    };
    assert_eq!(tracker.accept_local(12, oversized.clone()), None);
    assert!(!tracker.should_apply_remote(&oversized));

    let mut watcher = ClipboardWatcher::default();
    assert!(format!("{watcher:?}").contains("ClipboardWatcher"));
    assert_eq!(watcher.poll_encoded(), None);
    assert_eq!(watcher.poll_with(1, || ClipboardRead::Busy), None);
    let retried = watcher.poll_with(1, || {
        ClipboardRead::Ready(ClipboardPayload {
            format: ClipboardFormat::Text,
            data: b"retry-ok".to_vec(),
            sensitivity: ClipboardSensitivity::Normal,
        })
    });
    assert!(retried.is_some());
    assert_eq!(watcher.poll_with(2, || ClipboardRead::Unsupported), None);
    assert_eq!(watcher.poll_with(2, || ClipboardRead::Busy), None);
    watcher.apply_encoded(b"bad");
    if let Some(raw) = encoded {
        watcher.apply_encoded(&raw);
    }
}
