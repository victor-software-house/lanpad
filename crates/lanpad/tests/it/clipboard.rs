use std::net::{SocketAddr, UdpSocket};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use lanpad::clipboard::{
    ClipboardEngine, ClipboardFormat, ClipboardFormatSet, ClipboardMessage, ClipboardOffer,
    ClipboardProbe, ClipboardSensitivity, ClipboardWatcher, DEFAULT_FETCH_TIMEOUT,
    MAX_CLIPBOARD_BYTES, cf_dib_to_png, decode_message, encode_message, lf_to_crlf,
    normalize_to_lf, unwrap_windows_html_format, wrap_windows_html_format,
};
use lanpad_protocol::focus::ReceiverEffects;
use lanpad_protocol::keymap::KeymapMode;
use lanpad_protocol::protocol::{EdgePosition, PadSize, Screen};
use lanpad_protocol::topology::Edge;
use lanpad_session::driver::{
    ClipboardTx, CursorControl, InputInjector, ReceiverConfig, SenderConfig, capture_channel,
    run_receiver_blocking, run_sender_blocking, shutdown_channel,
};
use lanpad_session::{Identity, Peer};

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
fn wire_codec_round_trips_all_delayed_messages_and_rejects_invalid_frames() {
    let mut set = ClipboardFormatSet::EMPTY;
    assert!(set.is_empty());
    set.insert(ClipboardFormat::Text);
    set.insert(ClipboardFormat::Html);
    set.insert(ClipboardFormat::Rtf);
    set.insert(ClipboardFormat::Image);
    assert_eq!(set.bits(), 0b1111);
    assert_eq!(
        set.to_vec(),
        vec![
            ClipboardFormat::Image,
            ClipboardFormat::Html,
            ClipboardFormat::Rtf,
            ClipboardFormat::Text,
        ]
    );
    assert_eq!(ClipboardFormatSet::from_bits(0b1111), Some(set));
    assert_eq!(ClipboardFormatSet::from_bits(0x80), None);
    assert_eq!(format!("{}", ClipboardFormat::Text), "text");
    assert_eq!(format!("{}", ClipboardFormat::Html), "html");
    assert_eq!(format!("{}", ClipboardFormat::Rtf), "rtf");
    assert_eq!(format!("{}", ClipboardFormat::Image), "image");

    let offer = ClipboardMessage::Offer(ClipboardOffer {
        generation: 42,
        formats: set,
        sensitivity: ClipboardSensitivity::Concealed,
    });
    let normal_offer = ClipboardMessage::Offer(ClipboardOffer {
        generation: 7,
        formats: ClipboardFormatSet::TEXT,
        sensitivity: ClipboardSensitivity::Normal,
    });
    let request = ClipboardMessage::Request {
        generation: 42,
        format: ClipboardFormat::Image,
    };
    let response = ClipboardMessage::Response {
        generation: 42,
        format: ClipboardFormat::Rtf,
        data: b"{\\rtf1 hi}".to_vec(),
    };
    let not_found = ClipboardMessage::NotFound {
        generation: 42,
        format: ClipboardFormat::Html,
    };

    assert_eq!(decode_message(&encode_message(&offer)), Some(offer));
    assert_eq!(
        decode_message(&encode_message(&normal_offer)),
        Some(normal_offer)
    );
    assert_eq!(decode_message(&encode_message(&request)), Some(request));
    assert_eq!(decode_message(&encode_message(&response)), Some(response));
    assert_eq!(decode_message(&encode_message(&not_found)), Some(not_found));

    assert_eq!(decode_message(b"short"), None);
    assert_eq!(
        decode_message(b"XXXX\x02\x02\x00\x00\x00\x00\x00\x00\x00\x01\x01"),
        None
    );
    assert_eq!(
        decode_message(b"LPCL\x01\x02\x00\x00\x00\x00\x00\x00\x00\x01\x01"),
        None
    );
    assert_eq!(
        decode_message(b"LPCL\x02\x09\x00\x00\x00\x00\x00\x00\x00\x01\x01"),
        None
    );
    assert_eq!(
        decode_message(b"LPCL\x02\x01\x00\x00\x00\x00\x00\x00\x00\x01\x01"),
        None
    );
    assert_eq!(
        decode_message(b"LPCL\x02\x01\x00\x00\x00\x00\x00\x00\x00\x01\x00\x00"),
        None
    );
    assert_eq!(
        decode_message(b"LPCL\x02\x01\x00\x00\x00\x00\x00\x00\x00\x01\x10\x00"),
        None
    );
    assert_eq!(
        decode_message(b"LPCL\x02\x01\x00\x00\x00\x00\x00\x00\x00\x01\x01\x01"),
        None
    );
    assert_eq!(
        decode_message(b"LPCL\x02\x02\x00\x00\x00\x00\x00\x00\x00\x01\x01\x00"),
        None
    );
    assert_eq!(
        decode_message(b"LPCL\x02\x02\x00\x00\x00\x00\x00\x00\x00\x01\x09"),
        None
    );
    assert_eq!(
        decode_message(b"LPCL\x02\x04\x00\x00\x00\x00\x00\x00\x00\x01\x01\x00"),
        None
    );
    assert_eq!(
        decode_message(b"LPCL\x02\x04\x00\x00\x00\x00\x00\x00\x00\x01\x09"),
        None
    );
    assert_eq!(
        decode_message(b"LPCL\x02\x03\x00\x00\x00\x00\x00\x00\x00\x01\x01\x00\x00"),
        None
    );
    assert_eq!(
        decode_message(b"LPCL\x02\x03\x00\x00\x00\x00\x00\x00\x00\x01\x09\x00\x00\x00\x01x"),
        None
    );
    assert_eq!(
        decode_message(b"LPCL\x02\x03\x00\x00\x00\x00\x00\x00\x00\x01\x01\x00\x00\x00\x05ok"),
        None
    );
}

#[test]
fn line_endings_and_html_wrapping_work() {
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
        assert_eq!(bytes[49 + 3], 255);
    }

    let dib32_bi_rgb_alpha = build_test_dib(1, 1, 32, 0);
    let png_alpha = cf_dib_to_png(&dib32_bi_rgb_alpha);
    assert!(png_alpha.is_some());
    if let Some(bytes) = png_alpha {
        assert_eq!(bytes[49 + 3], 0xfe);
    }

    assert_eq!(cf_dib_to_png(&[0_u8; 10]), None);
    assert_eq!(cf_dib_to_png(&build_test_dib(0, 2, 24, 0)), None);
    assert_eq!(cf_dib_to_png(&build_test_dib(2, 2, 16, 0)), None);
    assert_eq!(cf_dib_to_png(&build_test_dib(2, 2, 24, 1)), None);
    assert_eq!(cf_dib_to_png(&dib24[..dib24.len() - 1]), None);
}

#[test]
fn engine_delayed_offer_cache_echo_suppression_and_disconnect_work() {
    let engine_a = ClipboardEngine::new(10);
    let engine_b = ClipboardEngine::new(20);
    assert!(format!("{engine_a:?}").contains("ClipboardEngine"));
    assert_eq!(DEFAULT_FETCH_TIMEOUT, Duration::from_secs(5));

    assert_eq!(
        engine_a.poll_offer_with(10, || ClipboardProbe::Unsupported),
        None
    );
    assert_eq!(engine_a.poll_offer_with(11, || ClipboardProbe::Busy), None);
    assert_eq!(
        engine_a.poll_offer_with(11, || ClipboardProbe::Unsupported),
        None
    );
    assert_eq!(engine_a.poll_offer_with(11, || ClipboardProbe::Busy), None);
    assert_eq!(
        engine_a.poll_offer_with(12, || ClipboardProbe::Ready {
            formats: ClipboardFormatSet::EMPTY,
            sensitivity: ClipboardSensitivity::Normal,
        }),
        None
    );

    let mut formats = ClipboardFormatSet::EMPTY;
    formats.insert(ClipboardFormat::Text);
    formats.insert(ClipboardFormat::Image);
    let offer_raw = engine_a.poll_offer_with(12, || ClipboardProbe::Ready {
        formats,
        sensitivity: ClipboardSensitivity::Normal,
    });
    assert!(offer_raw.is_some());
    let Some(offer_bytes) = offer_raw else {
        return;
    };

    let offered = Arc::new(Mutex::new(None));
    let offered_clone = Arc::clone(&offered);
    engine_b.handle_inbound_with(
        &offer_bytes,
        |offer| {
            if let Ok(mut g) = offered_clone.lock() {
                *g = Some(offer);
            }
            engine_b.record_promised_seq(offer.generation, 21);
        },
        |_, _, _| {},
    );
    let promised_gen = offered
        .lock()
        .ok()
        .and_then(|g| g.map(|o| o.generation))
        .unwrap_or(0);
    assert_eq!(promised_gen, 1);
    assert_eq!(
        engine_b.poll_offer_with(21, || ClipboardProbe::Ready {
            formats,
            sensitivity: ClipboardSensitivity::Normal,
        }),
        None
    );

    assert_eq!(
        engine_b.fetch_remote_format(
            promised_gen,
            ClipboardFormat::Text,
            Duration::from_millis(50)
        ),
        None
    );

    let mut watcher = ClipboardWatcher::default();
    assert!(format!("{watcher:?}").contains("ClipboardWatcher"));
    assert_eq!(watcher.poll_encoded(), None);
    watcher.apply_encoded(b"bad");
    watcher.apply_encoded(&offer_bytes);
    watcher.engine().on_remote_lost(promised_gen);
    watcher.detach_tx();

    let resp_raw = encode_message(&ClipboardMessage::Response {
        generation: promised_gen,
        format: ClipboardFormat::Text,
        data: b"lazy-text".to_vec(),
    });
    engine_b.handle_inbound_with(&resp_raw, |_| {}, |_, _, _| {});
    assert_eq!(
        engine_b.fetch_remote_format(
            promised_gen,
            ClipboardFormat::Text,
            Duration::from_millis(50)
        ),
        Some(b"lazy-text".to_vec())
    );

    let nf_raw = encode_message(&ClipboardMessage::NotFound {
        generation: promised_gen,
        format: ClipboardFormat::Image,
    });
    engine_b.handle_inbound_with(&nf_raw, |_| {}, |_, _, _| {});
    assert_eq!(
        engine_b.fetch_remote_format(
            promised_gen,
            ClipboardFormat::Image,
            Duration::from_millis(50)
        ),
        None
    );

    assert_eq!(
        engine_b.fetch_remote_format(
            promised_gen,
            ClipboardFormat::Rtf,
            Duration::from_millis(50)
        ),
        None
    );
    assert_eq!(
        engine_b.fetch_remote_format(
            promised_gen + 99,
            ClipboardFormat::Text,
            Duration::from_millis(50)
        ),
        None
    );

    let offer2 = encode_message(&ClipboardMessage::Offer(ClipboardOffer {
        generation: 2,
        formats: ClipboardFormatSet::TEXT,
        sensitivity: ClipboardSensitivity::Normal,
    }));
    engine_b.handle_inbound_with(
        &offer2,
        |o| engine_b.clear_promise_pending(o.generation),
        |_, _, _| {},
    );
    engine_b.on_remote_lost(2);
    assert_eq!(
        engine_b.fetch_remote_format(2, ClipboardFormat::Text, Duration::from_millis(20)),
        None
    );
}

#[test]
fn live_quic_delayed_clipboard_round_trip_serves_formats_on_demand() {
    struct MacPeer(Arc<ClipboardEngine>);
    impl CursorControl for MacPeer {
        fn hide_and_dissociate(&mut self) {}
        fn show(&mut self) {}
        fn warp_and_show(&mut self, _edge: Edge, _edge_pos: EdgePosition) {}
        fn primary_screen(&self) -> Screen {
            Screen {
                width: 1000,
                height: 800,
            }
        }
        fn pad_size(&self) -> PadSize {
            PadSize {
                width: 1000,
                height: 600,
            }
        }
        fn attach_clipboard_tx(&mut self, tx: ClipboardTx) {
            self.0.attach_tx(tx);
        }
        fn detach_clipboard_tx(&mut self) {
            self.0.detach_tx();
        }
        fn poll_clipboard(&mut self) -> Option<Vec<u8>> {
            let mut formats = ClipboardFormatSet::EMPTY;
            formats.insert(ClipboardFormat::Image);
            formats.insert(ClipboardFormat::Text);
            self.0.poll_offer_with(2, || ClipboardProbe::Ready {
                formats,
                sensitivity: ClipboardSensitivity::Normal,
            })
        }
        fn apply_clipboard(&mut self, payload: &[u8]) {
            self.0.handle_inbound_with(
                payload,
                |o| self.0.record_promised_seq(o.generation, 99),
                |generation, format, tx| {
                    let data = match format {
                        ClipboardFormat::Image => Some(b"PNG-BYTES".to_vec()),
                        ClipboardFormat::Text => Some(vec![0_u8; MAX_CLIPBOARD_BYTES]),
                        ClipboardFormat::Html | ClipboardFormat::Rtf => None,
                    };
                    ClipboardEngine::send_rendered_reply(generation, format, data, &tx);
                },
            );
        }
    }

    struct WinPeer(Arc<ClipboardEngine>);
    impl InputInjector for WinPeer {
        fn ensure_active_desktop(&mut self) {}
        fn apply(&mut self, _effects: &ReceiverEffects) {}
        fn release_all(&mut self) {}
        fn warp_to_entry(&mut self, _return_edge: Edge, _edge_pos: EdgePosition) {}
        fn poll_return_edge(&mut self, _return_edge: Edge) -> Option<EdgePosition> {
            None
        }
        fn attach_clipboard_tx(&mut self, tx: ClipboardTx) {
            self.0.attach_tx(tx);
        }
        fn detach_clipboard_tx(&mut self) {
            self.0.detach_tx();
        }
        fn apply_clipboard(&mut self, payload: &[u8]) {
            self.0.handle_inbound_with(
                payload,
                |o| self.0.record_promised_seq(o.generation, 55),
                |generation, format, tx| {
                    ClipboardEngine::send_rendered_reply(generation, format, None, &tx);
                },
            );
        }
    }

    let (Ok(sender_id), Ok(receiver_id)) = (Identity::generate(), Identity::generate()) else {
        return;
    };
    let port = UdpSocket::bind("127.0.0.1:0")
        .and_then(|s| s.local_addr())
        .map_or(24_899, |a| a.port());
    let bind_addr = SocketAddr::from(([127, 0, 0, 1], port));
    let peer = Peer {
        addr: bind_addr,
        public_key: receiver_id.public_key(),
    };

    let engine_mac = ClipboardEngine::new(1);
    let engine_win = ClipboardEngine::new(1);
    let mac_clone = Arc::clone(&engine_mac);
    let win_clone = Arc::clone(&engine_win);

    let (shut_tx, shut_rx_win) = shutdown_channel();
    let shut_rx_mac = shut_rx_win.clone();
    let (_cap_tx, cap_rx) = capture_channel(8);

    let trusted = vec![sender_id.public_key()];
    let srv = thread::spawn(move || {
        let mut inj = WinPeer(win_clone);
        let cfg = ReceiverConfig::new(bind_addr, Edge::Bottom);
        let _ = run_receiver_blocking(receiver_id, trusted, cfg, &mut inj, shut_rx_win);
    });
    thread::sleep(Duration::from_millis(120));
    let cli = thread::spawn(move || {
        let mut cur = MacPeer(mac_clone);
        let cfg = SenderConfig::new(peer, Edge::Top, KeymapMode::Raw);
        let _ = run_sender_blocking(sender_id, cfg, cap_rx, &mut cur, shut_rx_mac);
    });

    // Wait for the 250ms clipboard offer tick from Mac -> Win.
    let mut got_image = None;
    for _ in 0..20 {
        got_image =
            engine_win.fetch_remote_format(1, ClipboardFormat::Image, Duration::from_secs(1));
        if got_image.is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(got_image, Some(b"PNG-BYTES".to_vec()));
    // Cached fetch returns immediately; oversized payload replies with
    // NotFound.
    assert_eq!(
        engine_win.fetch_remote_format(1, ClipboardFormat::Image, Duration::from_millis(50)),
        Some(b"PNG-BYTES".to_vec())
    );
    assert_eq!(
        engine_win.fetch_remote_format(1, ClipboardFormat::Text, Duration::from_secs(1)),
        None
    );

    shut_tx.trigger();
    let _ = cli.join();
    let _ = srv.join();
}
