use std::net::UdpSocket;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use lanpad_protocol::focus::{FocusMachine, FocusOwner, ReceiverEffects, ReceiverState};
use lanpad_protocol::keymap::{KeymapMode, hid};
use lanpad_protocol::protocol::{
    Buttons, Contact, Contacts, EdgePosition, KeyEvent, MouseButton, PadSize, Screen,
};
use lanpad_protocol::topology::Edge;
use lanpad_session::driver::{
    ButtonState, CaptureInput, CursorControl, InputInjector, ReceiverConfig, SenderConfig,
    SenderHandle, capture_channel, run_receiver_blocking, run_receiver_session,
    run_sender_blocking, run_sender_session, shutdown_channel,
};
use lanpad_session::{Identity, Peer, Server, SessionConfig, connect};
use tokio::sync::Notify;
use tokio::time::{sleep, timeout};

use crate::common::localhost_any;

#[derive(Debug, Default)]
struct CursorLog {
    hidden: bool,
    warped: Vec<(Edge, EdgePosition)>,
    shows: usize,
    outbound_clipboard: Option<Vec<u8>>,
    inbound_clipboard: Vec<Vec<u8>>,
}

#[derive(Debug, Clone, Default)]
struct RecordingCursor {
    log: Arc<Mutex<CursorLog>>,
}

impl CursorControl for RecordingCursor {
    fn hide_and_dissociate(&mut self) {
        if let Ok(mut guard) = self.log.lock() {
            guard.hidden = true;
        }
    }

    fn show(&mut self) {
        if let Ok(mut guard) = self.log.lock() {
            guard.hidden = false;
            guard.shows = guard.shows.saturating_add(1);
        }
    }

    fn warp_and_show(&mut self, edge: Edge, edge_pos: EdgePosition) {
        if let Ok(mut guard) = self.log.lock() {
            guard.hidden = false;
            guard.warped.push((edge, edge_pos));
        }
    }

    fn primary_screen(&self) -> Screen {
        Screen {
            width: 1512,
            height: 982,
        }
    }

    fn pad_size(&self) -> PadSize {
        PadSize {
            width: 1300,
            height: 820,
        }
    }

    fn poll_clipboard(&mut self) -> Option<Vec<u8>> {
        self.log
            .lock()
            .ok()
            .and_then(|mut guard| guard.outbound_clipboard.take())
    }

    fn apply_clipboard(&mut self, payload: &[u8]) {
        if let Ok(mut guard) = self.log.lock() {
            guard.inbound_clipboard.push(payload.to_vec());
        }
    }
}

#[derive(Debug, Default)]
struct InjectorLog {
    peer_geometry: Option<(Screen, PadSize)>,
    keys_down: Vec<u16>,
    keys_up: Vec<u16>,
    buttons: Vec<(MouseButton, bool)>,
    moves: Vec<(i16, i16)>,
    wheels: Vec<(i16, i16)>,
    contact_batches: Vec<(usize, Buttons)>,
    warps: Vec<(Edge, EdgePosition)>,
    release_all_calls: usize,
    pending_return: Option<EdgePosition>,
    outbound_clipboard: Option<Vec<u8>>,
    inbound_clipboard: Vec<Vec<u8>>,
}

#[derive(Debug, Clone, Default)]
struct RecordingInjector {
    log: Arc<Mutex<InjectorLog>>,
    notify: Arc<Notify>,
}

impl InputInjector for RecordingInjector {
    fn configure_peer(&mut self, sender_screen: Screen, sender_pad: PadSize) {
        if let Ok(mut guard) = self.log.lock() {
            guard.peer_geometry = Some((sender_screen, sender_pad));
        }
        self.notify.notify_waiters();
    }

    fn ensure_active_desktop(&mut self) {}

    fn apply(&mut self, effects: &ReceiverEffects) {
        if let Ok(mut guard) = self.log.lock() {
            if effects.release_all {
                guard.release_all_calls = guard.release_all_calls.saturating_add(1);
            }
            if let Some(code) = effects.key_down {
                guard.keys_down.push(code);
            }
            if let Some(code) = effects.key_up {
                guard.keys_up.push(code);
            }
            for &code in &effects.resync_keys {
                guard.keys_down.push(code);
            }
            if let Some(button) = effects.button {
                guard.buttons.push(button);
            }
            if let Some(mv) = effects.pointer_move {
                guard.moves.push(mv);
            }
            if let Some(wheel) = effects.wheel {
                guard.wheels.push(wheel);
            }
            if let Some(contacts) = effects.contacts {
                guard
                    .contact_batches
                    .push((contacts.len(), effects.contact_buttons.unwrap_or_default()));
            }
        }
        self.notify.notify_waiters();
    }

    fn release_all(&mut self) {
        if let Ok(mut guard) = self.log.lock() {
            guard.release_all_calls = guard.release_all_calls.saturating_add(1);
        }
        self.notify.notify_waiters();
    }

    fn warp_to_entry(&mut self, return_edge: Edge, edge_pos: EdgePosition) {
        if let Ok(mut guard) = self.log.lock() {
            guard.warps.push((return_edge, edge_pos));
        }
        self.notify.notify_waiters();
    }

    fn poll_return_edge(&mut self, _return_edge: Edge) -> Option<EdgePosition> {
        self.log
            .lock()
            .ok()
            .and_then(|mut guard| guard.pending_return.take())
    }

    fn poll_clipboard(&mut self) -> Option<Vec<u8>> {
        self.log
            .lock()
            .ok()
            .and_then(|mut guard| guard.outbound_clipboard.take())
    }

    fn apply_clipboard(&mut self, payload: &[u8]) {
        if let Ok(mut guard) = self.log.lock() {
            guard.inbound_clipboard.push(payload.to_vec());
        }
        self.notify.notify_waiters();
    }
}

fn send_sample_batch(tx: &SenderHandle) {
    assert!(
        tx.try_send(CaptureInput::EdgeCrossed { edge_pos: 32_768 }),
        "send edge crossing"
    );
    assert!(
        tx.try_send(CaptureInput::Key(KeyEvent::Down {
            usage: hid::KEY_LGUI,
            at_us: 10_000,
        })),
        "send left command key down"
    );
    assert!(
        tx.try_send(CaptureInput::Key(KeyEvent::Down {
            usage: hid::KEY_C,
            at_us: 11_000,
        })),
        "send c key down"
    );
    assert!(
        tx.try_send(CaptureInput::Button {
            button: MouseButton::Left,
            state: ButtonState::Pressed,
            at_us: 12_000,
        }),
        "send left mouse press"
    );
    assert!(
        tx.try_send(CaptureInput::PointerMove {
            dx: 12,
            dy: -8,
            at_us: 13_000,
        }),
        "send pointer move"
    );
    assert!(
        tx.try_send(CaptureInput::Wheel {
            dx: 0,
            dy: 3,
            at_us: 14_000,
        }),
        "send wheel event"
    );

    let Ok(contacts) = Contacts::from_slice(&[Contact {
        id: 1,
        x: 1000,
        y: 2000,
    }]) else {
        assert_eq!("contacts slice", "", "valid single contact");
        return;
    };
    assert!(
        tx.try_send(CaptureInput::Contacts {
            contacts,
            buttons: Buttons::EMPTY,
            at_us: 15_000,
        }),
        "send contact snapshot"
    );
}

async fn verify_received_and_return(
    tx: &SenderHandle,
    injector_log: &Arc<Mutex<InjectorLog>>,
    injector_notify: &Notify,
    cursor_log: &Arc<Mutex<CursorLog>>,
) {
    let wait_res = timeout(Duration::from_secs(3), async {
        loop {
            let ready = injector_log.lock().is_ok_and(|g| {
                g.contact_batches.len() >= 3 && g.keys_down == vec![hid::KEY_LCTRL, hid::KEY_C]
            });
            if ready {
                break;
            }
            injector_notify.notified().await;
        }
    })
    .await;
    assert_eq!(
        wait_res.err().map(|e| e.to_string()),
        None,
        "receiver should settle repeat within timeout"
    );

    if let Ok(mut guard) = cursor_log.lock() {
        guard.outbound_clipboard = Some(b"mac-to-win".to_vec());
    }
    if let Ok(mut guard) = injector_log.lock() {
        guard.outbound_clipboard = Some(b"win-to-mac".to_vec());
    }
    let clip_wait = timeout(Duration::from_secs(3), async {
        loop {
            let win_got = injector_log
                .lock()
                .is_ok_and(|g| g.inbound_clipboard == vec![b"mac-to-win".to_vec()]);
            let mac_got = cursor_log
                .lock()
                .is_ok_and(|g| g.inbound_clipboard == vec![b"win-to-mac".to_vec()]);
            if win_got && mac_got {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert_eq!(
        clip_wait.err().map(|e| e.to_string()),
        None,
        "bidirectional clipboard sync should complete"
    );

    if let Ok(mut guard) = injector_log.lock() {
        assert_eq!(
            guard.peer_geometry,
            Some((
                Screen {
                    width: 1512,
                    height: 982,
                },
                PadSize {
                    width: 1300,
                    height: 820,
                },
            )),
            "expected peer screen and pad dimensions"
        );
        assert_eq!(guard.warps, vec![(Edge::Bottom, 32_768)], "expected warp");
        assert_eq!(
            guard.buttons,
            vec![(MouseButton::Left, true)],
            "expected mouse press"
        );
        assert_eq!(guard.moves, vec![(12, -8)], "expected move");
        assert_eq!(guard.wheels, vec![(0, 3)], "expected wheel");
        guard.pending_return = Some(40_000);
    }

    assert!(
        tx.try_send(CaptureInput::Key(KeyEvent::Up {
            usage: hid::KEY_C,
            at_us: 20_000,
        })),
        "send c key up"
    );

    let return_res = timeout(Duration::from_secs(3), async {
        loop {
            let returned = cursor_log.lock().is_ok_and(|g| !g.warped.is_empty());
            if returned {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert_eq!(
        return_res.err().map(|e| e.to_string()),
        None,
        "sender should handle return edge"
    );

    if let Ok(guard) = cursor_log.lock() {
        assert_eq!(
            guard.warped,
            vec![(Edge::Top, 40_000)],
            "expected sender warp"
        );
        assert!(!guard.hidden, "cursor should be visible again");
    }
    if let Ok(guard) = injector_log.lock() {
        assert!(
            guard.release_all_calls >= 1,
            "release_all should run on return edge"
        );
    }
}

#[tokio::test]
async fn sender_and_receiver_drive_ordered_input_settle_repeat_and_return_edge() {
    let Ok(sender_id) = Identity::ephemeral() else {
        assert_eq!("sender id", "");
        return;
    };
    let Ok(recv_id) = Identity::ephemeral() else {
        assert_eq!("receiver id", "");
        return;
    };

    let Ok(mut server) = Server::bind(
        localhost_any(),
        &recv_id,
        &[sender_id.public_key()],
        SessionConfig::default(),
    ) else {
        assert_eq!("server bind", "");
        return;
    };
    let Ok(addr) = server.local_addr() else {
        assert_eq!("local addr", "");
        return;
    };

    let mut cursor = RecordingCursor::default();
    let mut injector = RecordingInjector::default();
    let cursor_log = Arc::clone(&cursor.log);
    let injector_log = Arc::clone(&injector.log);
    let injector_notify = Arc::clone(&injector.notify);

    let (tx, mut rx) = capture_channel(64);
    let (s_shutdown_tx, mut s_shutdown_rx) = shutdown_channel();
    let (r_shutdown_tx, mut r_shutdown_rx) = shutdown_channel();

    let server_task = tokio::spawn(async move {
        let Ok(session) = server.accept().await else {
            return;
        };
        let mut state = ReceiverState::new();
        let cfg = ReceiverConfig::new(localhost_any(), Edge::Bottom);
        let _ = run_receiver_session(
            session,
            1,
            &mut state,
            &mut injector,
            &cfg,
            &mut r_shutdown_rx,
        )
        .await;
    });

    let peer = Peer {
        addr,
        key: recv_id.public_key(),
    };
    let sender_task = tokio::spawn(async move {
        let Ok(session) = connect(&sender_id, &peer).await else {
            return FocusOwner::Mac;
        };
        let mut focus = FocusMachine::new();
        let cfg = SenderConfig::new(peer, Edge::Top, KeymapMode::SmartMac);
        let _ = run_sender_session(
            session,
            &mut focus,
            &mut rx,
            &mut cursor,
            &cfg,
            &mut s_shutdown_rx,
        )
        .await;
        focus.focus()
    });

    send_sample_batch(&tx);
    verify_received_and_return(&tx, &injector_log, &injector_notify, &cursor_log).await;

    s_shutdown_tx.trigger();
    r_shutdown_tx.trigger();
    assert_eq!(sender_task.await.ok(), Some(FocusOwner::Mac));
    assert_eq!(server_task.await.err().map(|e| e.to_string()), None);
}

#[test]
fn blocking_loops_drop_disconnected_input_and_stop_cleanly() {
    let Ok(sender_id) = Identity::ephemeral() else {
        assert_eq!("sender id", "");
        return;
    };
    let Ok(recv_id) = Identity::ephemeral() else {
        assert_eq!("recv id", "");
        return;
    };
    let recv_key = recv_id.public_key();

    let Ok(probe_sock) = UdpSocket::bind(localhost_any()) else {
        assert_eq!("probe port", "");
        return;
    };
    let Ok(addr) = probe_sock.local_addr() else {
        assert_eq!("local addr", "");
        return;
    };
    drop(probe_sock);

    let (cap_tx, cap_rx) = capture_channel(32);
    let (s_shut_tx, s_shut_rx) = shutdown_channel();
    let (r_shut_tx, r_shut_rx) = shutdown_channel();

    assert!(cap_tx.try_send(CaptureInput::EdgeCrossed { edge_pos: 100 }));
    assert!(cap_tx.try_send(CaptureInput::Key(KeyEvent::Down {
        usage: hid::KEY_V,
        at_us: 1,
    })));

    let mut cursor = RecordingCursor::default();
    let mut send_cfg = SenderConfig::new(
        Peer {
            addr,
            key: recv_key,
        },
        Edge::Top,
        KeymapMode::Raw,
    );
    send_cfg.reconnect_min = Duration::from_millis(30);
    send_cfg.reconnect_max = Duration::from_millis(60);

    let s_id_clone = sender_id.clone();
    let send_thread = thread::spawn(move || {
        run_sender_blocking(s_id_clone, send_cfg, cap_rx, &mut cursor, s_shut_rx)
    });

    thread::sleep(Duration::from_millis(40));

    let mut injector = RecordingInjector::default();
    let injector_log = Arc::clone(&injector.log);
    let recv_cfg = ReceiverConfig::new(addr, Edge::Bottom);
    let recv_trusted = vec![sender_id.public_key()];
    let recv_thread = thread::spawn(move || {
        run_receiver_blocking(recv_id, recv_trusted, recv_cfg, &mut injector, r_shut_rx)
    });

    let _ = cap_tx.try_send(CaptureInput::LinkChanged);

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        let ready = injector_log.lock().is_ok_and(|g| !g.warps.is_empty());
        if ready {
            break;
        }
        let _ = cap_tx.try_send(CaptureInput::EdgeCrossed { edge_pos: 500 });
        thread::sleep(Duration::from_millis(25));
    }

    assert!(cap_tx.try_send(CaptureInput::Key(KeyEvent::Down {
        usage: hid::KEY_C,
        at_us: 50_000,
    })));

    let key_deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < key_deadline {
        let got_c = injector_log
            .lock()
            .is_ok_and(|g| g.keys_down.contains(&hid::KEY_C));
        if got_c {
            break;
        }
        thread::sleep(Duration::from_millis(15));
    }

    if let Ok(guard) = injector_log.lock() {
        assert_eq!(guard.keys_down, vec![hid::KEY_C]);
    }

    assert!(cap_tx.try_send(CaptureInput::ReleaseGesture));
    let release_deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < release_deadline {
        let released = injector_log.lock().is_ok_and(|g| g.release_all_calls >= 1);
        if released {
            break;
        }
        thread::sleep(Duration::from_millis(15));
    }
    assert!(cap_tx.try_send(CaptureInput::LinkChanged));
    thread::sleep(Duration::from_millis(20));

    s_shut_tx.trigger();
    r_shut_tx.trigger();
    assert!(matches!(send_thread.join(), Ok(Ok(()))));
    assert!(matches!(recv_thread.join(), Ok(Ok(()))));
}
