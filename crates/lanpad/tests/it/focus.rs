use lanpad::focus::{
    CursorAction, DEFAULT_MAX_KEY_AGE_US, Effects, FocusEvent, FocusMachine, FocusOwner,
    ReceiverEffects, ReceiverState,
};
use lanpad::protocol::{
    Buttons, Contact, ContactFrame, Contacts, KeyEvent, KeySet, MouseButton, ReturnRequest,
    StreamMessage,
};

#[test]
fn initial_state_starts_on_mac_without_connection() {
    let mac = FocusMachine::new();
    assert_eq!(mac.focus(), FocusOwner::Mac);
    assert!(!mac.swallows_local_input());
    assert_eq!(mac.epoch(), 0);
    assert_eq!(mac.conn(), None);
    assert!(mac.pc_held().is_empty());
    assert!(mac.touch().is_empty());
    assert_eq!(mac.seq(), 0);
    assert_eq!(mac.sent(), 0);

    let win = ReceiverState::new();
    assert_eq!(win.conn(), None);
    assert_eq!(win.active_epoch(), None);
    assert!(win.held_keys().is_empty());
    assert!(win.contacts().is_empty());
    assert!(!win.is_resyncing());
}

#[test]
fn crossing_without_connection_changes_nothing() {
    let mut mac = FocusMachine::new();
    let effects = mac.on(FocusEvent::EdgeCrossed { edge_pos: 1_000 });
    assert_eq!(effects, Effects::default());
    assert_eq!(mac.focus(), FocusOwner::Mac);
    assert_eq!(mac.epoch(), 0);
}

#[test]
fn crossing_with_open_connection_moves_focus_to_pc_and_hides_cursor() {
    let mut mac = FocusMachine::new();
    assert_eq!(mac.on(FocusEvent::Connect), Effects::default());
    assert_eq!(mac.conn(), Some(1));

    let effects = mac.on(FocusEvent::EdgeCrossed { edge_pos: 12_345 });
    assert_eq!(mac.focus(), FocusOwner::Pc);
    assert!(mac.swallows_local_input());
    assert_eq!(mac.epoch(), 1);
    assert_eq!(
        effects,
        Effects {
            stream: Some(StreamMessage::Enter {
                epoch: 1,
                edge_pos: 12_345,
            }),
            dgram: None,
            cursor: Some(CursorAction::HideAndDissociate),
        }
    );
}

#[test]
fn return_edge_with_matching_conn_and_epoch_warps_and_leaves() {
    let mut mac = FocusMachine::new();
    let _ = mac.on(FocusEvent::Connect);
    let _ = mac.on(FocusEvent::EdgeCrossed { edge_pos: 500 });

    let effects = mac.on(FocusEvent::ReturnRequested {
        conn: 1,
        request: ReturnRequest {
            epoch: 1,
            edge_pos: 40_000,
        },
    });
    assert_eq!(mac.focus(), FocusOwner::Mac);
    assert_eq!(mac.epoch(), 2);
    assert_eq!(
        effects,
        Effects {
            stream: Some(StreamMessage::Leave { epoch: 1 }),
            dgram: None,
            cursor: Some(CursorAction::WarpAndShow { edge_pos: 40_000 }),
        }
    );
}

#[test]
fn return_edge_ignores_stale_epoch_or_wrong_connection() {
    let mut mac = FocusMachine::new();
    let _ = mac.on(FocusEvent::Connect);
    let _ = mac.on(FocusEvent::EdgeCrossed { edge_pos: 500 });

    let stale_epoch = mac.on(FocusEvent::ReturnRequested {
        conn: 1,
        request: ReturnRequest {
            epoch: 0,
            edge_pos: 100,
        },
    });
    assert_eq!(stale_epoch, Effects::default());
    assert_eq!(mac.focus(), FocusOwner::Pc);

    let wrong_conn = mac.on(FocusEvent::ReturnRequested {
        conn: 2,
        request: ReturnRequest {
            epoch: 1,
            edge_pos: 100,
        },
    });
    assert_eq!(wrong_conn, Effects::default());
    assert_eq!(mac.focus(), FocusOwner::Pc);
}

#[test]
fn connection_lost_while_pc_has_focus_releases_at_once() {
    let mut mac = FocusMachine::new();
    let _ = mac.on(FocusEvent::Connect);
    let _ = mac.on(FocusEvent::EdgeCrossed { edge_pos: 0 });
    let _ = mac.on(FocusEvent::Key(KeyEvent::Down {
        usage: 0x04,
        at_us: 10,
    }));

    let effects = mac.on(FocusEvent::ConnectionLost);
    assert_eq!(mac.focus(), FocusOwner::Mac);
    assert_eq!(mac.conn(), None);
    assert_eq!(mac.epoch(), 2);
    assert!(mac.pc_held().is_empty());
    assert_eq!(mac.sent(), 0);
    assert_eq!(
        effects,
        Effects {
            stream: None,
            dgram: None,
            cursor: Some(CursorAction::Show),
        }
    );

    let _ = mac.on(FocusEvent::Connect);
    assert_eq!(mac.conn(), Some(2));
}

#[test]
fn release_gesture_while_pc_has_focus_returns_to_mac_and_sends_leave() {
    let mut mac = FocusMachine::new();
    let _ = mac.on(FocusEvent::Connect);
    let _ = mac.on(FocusEvent::EdgeCrossed { edge_pos: 10 });
    let _ = mac.on(FocusEvent::Key(KeyEvent::Down {
        usage: 0x07,
        at_us: 50,
    }));

    let effects = mac.on(FocusEvent::ReleaseGesture);
    assert_eq!(mac.focus(), FocusOwner::Mac);
    assert_eq!(mac.epoch(), 2);
    assert!(mac.pc_held().is_empty());
    assert_eq!(
        effects,
        Effects {
            stream: Some(StreamMessage::Leave { epoch: 1 }),
            dgram: None,
            cursor: Some(CursorAction::Show),
        }
    );
}

#[test]
fn mac_ignores_keys_and_snapshots_while_mac_owns_focus() {
    let mut mac = FocusMachine::new();
    let _ = mac.on(FocusEvent::Connect);

    assert_eq!(
        mac.on(FocusEvent::Key(KeyEvent::Down {
            usage: 0x04,
            at_us: 10,
        })),
        Effects::default()
    );
    assert_eq!(
        mac.on(FocusEvent::Button {
            button: MouseButton::Left,
            pressed: true,
            at_us: 11,
        }),
        Effects::default()
    );
    assert_eq!(
        mac.on(FocusEvent::PointerMove {
            dx: 5,
            dy: -3,
            at_us: 12,
        }),
        Effects::default()
    );
    assert_eq!(
        mac.on(FocusEvent::Wheel {
            dx: 0,
            dy: 1,
            at_us: 13,
        }),
        Effects::default()
    );
    assert_eq!(
        mac.on(FocusEvent::SendSnapshot {
            at_us: 14,
            buttons: Buttons::EMPTY,
        }),
        Effects::default()
    );
    assert_eq!(mac.sent(), 0);
    assert_eq!(mac.seq(), 0);
}

#[test]
fn keys_and_snapshots_track_sent_count_and_seq_on_pc() {
    let mut mac = FocusMachine::new();
    let _ = mac.on(FocusEvent::Connect);
    let _ = mac.on(FocusEvent::EdgeCrossed { edge_pos: 0 });

    let mut contacts = Contacts::new();
    assert_eq!(
        contacts.try_push(Contact {
            id: 1,
            x: 300,
            y: 400,
        }),
        Ok(())
    );
    assert_eq!(
        mac.on(FocusEvent::ContactsChanged(contacts)),
        Effects::default()
    );

    let down = KeyEvent::Down {
        usage: 0x04,
        at_us: 1_000,
    };
    assert_eq!(
        mac.on(FocusEvent::Key(down)).stream,
        Some(StreamMessage::Key(down))
    );
    assert_eq!(mac.on(FocusEvent::Key(down)), Effects::default());
    assert_eq!(mac.sent(), 1);

    let snap = mac.on(FocusEvent::SendSnapshot {
        at_us: 1_500,
        buttons: Buttons::LEFT,
    });
    let mut expected_keys = KeySet::new();
    assert_eq!(expected_keys.insert(0x04), Ok(true));
    assert_eq!(mac.seq(), 1);
    assert_eq!(
        snap.dgram,
        Some(ContactFrame {
            epoch: 1,
            seq: 1,
            at_us: 1_500,
            sent_keys: 1,
            contacts,
            buttons: Buttons::LEFT,
            keys_held: expected_keys,
        })
    );

    let up = KeyEvent::Up {
        usage: 0x04,
        at_us: 2_000,
    };
    assert_eq!(
        mac.on(FocusEvent::Key(up)).stream,
        Some(StreamMessage::Key(up))
    );
    assert_eq!(mac.on(FocusEvent::Key(up)), Effects::default());
    assert_eq!(mac.sent(), 2);
    assert!(mac.pc_held().is_empty());
}

#[test]
fn receiver_applies_keys_and_contacts_in_order() {
    let mut win = ReceiverState::new();
    assert_eq!(win.on_connect(1), ReceiverEffects::default());

    let _ = win.on_stream(
        1,
        StreamMessage::Enter {
            epoch: 1,
            edge_pos: 0,
        },
        10_000,
    );
    assert_eq!(win.active_epoch(), Some(1));

    let k1 = win.on_stream(
        1,
        StreamMessage::Key(KeyEvent::Down {
            usage: 0x04,
            at_us: 100,
        }),
        10_100,
    );
    assert_eq!(k1.key_down, Some(0x04));
    assert_eq!(win.got_keys(), 1);

    let mut contacts = Contacts::new();
    assert_eq!(
        contacts.try_push(Contact {
            id: 1,
            x: 500,
            y: 600,
        }),
        Ok(())
    );
    let mut keys = KeySet::new();
    assert_eq!(keys.insert(0x04), Ok(true));
    let snap = ContactFrame {
        epoch: 1,
        seq: 2,
        at_us: 200,
        sent_keys: 1,
        contacts,
        buttons: Buttons::EMPTY,
        keys_held: keys,
    };
    assert_eq!(win.on_datagram(1, snap).contacts, Some(contacts));
    assert_eq!(win.last_seq(), 2);

    let older_snap = ContactFrame { seq: 1, ..snap };
    assert_eq!(win.on_datagram(1, older_snap), ReceiverEffects::default());
    assert_eq!(win.last_seq(), 2);
}

#[test]
fn receiver_drops_stale_press_releases_once_and_resyncs_without_stuck_key() {
    let mut win = ReceiverState::new();
    let _ = win.on_connect(1);
    let _ = win.on_stream(
        1,
        StreamMessage::Enter {
            epoch: 1,
            edge_pos: 0,
        },
        1_000,
    );

    let k2_down = KeyEvent::Down {
        usage: 0x05,
        at_us: 1_000,
    };
    let _ = win.on_stream(1, StreamMessage::Key(k2_down), 1_000);
    assert_eq!(win.held_keys().as_slice(), &[0x05]);

    let stale_at_us = 2_000;
    let stale_recv_at_us = stale_at_us + DEFAULT_MAX_KEY_AGE_US + 10_000;
    let k1_stale = KeyEvent::Down {
        usage: 0x04,
        at_us: stale_at_us,
    };
    let stale_fx = win.on_stream(1, StreamMessage::Key(k1_stale), stale_recv_at_us);
    assert!(stale_fx.release_all);
    assert_eq!(stale_fx.key_down, None);
    assert!(win.held_keys().is_empty());
    assert!(win.is_resyncing());
    assert_eq!(win.got_keys(), 2);

    let mut held_before_release = KeySet::new();
    assert_eq!(held_before_release.insert(0x04), Ok(true));
    assert_eq!(held_before_release.insert(0x05), Ok(true));
    let stale_snap = ContactFrame {
        epoch: 1,
        seq: 1,
        at_us: stale_at_us,
        sent_keys: 2,
        contacts: Contacts::new(),
        buttons: Buttons::EMPTY,
        keys_held: held_before_release,
    };

    let k1_up = KeyEvent::Up {
        usage: 0x04,
        at_us: 2_500,
    };
    let up_fx = win.on_stream(1, StreamMessage::Key(k1_up), stale_recv_at_us + 500);
    assert_eq!(up_fx.key_up, Some(0x04));
    assert_eq!(win.got_keys(), 3);

    let mismatch_fx = win.on_datagram(1, stale_snap);
    assert!(mismatch_fx.resync_keys.is_empty());
    assert!(win.is_resyncing());

    let mut held_after_release = KeySet::new();
    assert_eq!(held_after_release.insert(0x05), Ok(true));
    let synced_snap = ContactFrame {
        epoch: 1,
        seq: 2,
        at_us: 2_600,
        sent_keys: 3,
        contacts: Contacts::new(),
        buttons: Buttons::EMPTY,
        keys_held: held_after_release,
    };
    let sync_fx = win.on_datagram(1, synced_snap);
    assert_eq!(sync_fx.resync_keys, held_after_release);
    assert!(!win.is_resyncing());
    assert_eq!(win.held_keys().as_slice(), &[0x05]);
}

#[test]
fn receiver_leave_loss_and_reconnect_drop_held_input() {
    let mut win = ReceiverState::new();
    assert_eq!(win.on_connect(1), ReceiverEffects::default());
    let _ = win.on_stream(
        1,
        StreamMessage::Enter {
            epoch: 1,
            edge_pos: 0,
        },
        10,
    );
    assert_eq!(
        win.request_return(999),
        Some(ReturnRequest {
            epoch: 1,
            edge_pos: 999,
        })
    );

    let _ = win.on_stream(
        1,
        StreamMessage::Key(KeyEvent::Down {
            usage: 0x04,
            at_us: 20,
        }),
        20,
    );
    let leave_fx = win.on_stream(1, StreamMessage::Leave { epoch: 1 }, 30);
    assert!(leave_fx.release_all);
    assert_eq!(win.active_epoch(), None);
    assert!(win.held_keys().is_empty());
    assert_eq!(win.request_return(999), None);

    let _ = win.on_stream(
        1,
        StreamMessage::Enter {
            epoch: 3,
            edge_pos: 0,
        },
        40,
    );
    let lost_fx = win.on_connection_lost();
    assert!(lost_fx.release_all);
    assert_eq!(win.conn(), None);
    assert_eq!(win.active_epoch(), None);

    let stale_msg = win.on_stream(
        1,
        StreamMessage::Enter {
            epoch: 4,
            edge_pos: 0,
        },
        50,
    );
    assert_eq!(stale_msg, ReceiverEffects::default());

    assert_eq!(win.on_connect(2), ReceiverEffects::default());
    assert_eq!(win.conn(), Some(2));
    let _ = win.on_stream(
        2,
        StreamMessage::Enter {
            epoch: 5,
            edge_pos: 0,
        },
        60,
    );
    let _ = win.on_stream(
        2,
        StreamMessage::Key(KeyEvent::Down {
            usage: 0x05,
            at_us: 65,
        }),
        65,
    );
    let reconnect_fx = win.on_connect(3);
    assert!(reconnect_fx.release_all);
    assert_eq!(win.conn(), Some(3));
    assert_eq!(win.active_epoch(), None);
    assert!(win.held_keys().is_empty());
}

#[test]
fn receiver_resync_keys_omits_keys_already_pressed_during_resync() {
    let mut win = ReceiverState::new();
    let _ = win.on_connect(1);
    let _ = win.on_stream(
        1,
        StreamMessage::Enter {
            epoch: 1,
            edge_pos: 0,
        },
        1_000,
    );

    let _ = win.on_stream(
        1,
        StreamMessage::Key(KeyEvent::Down {
            usage: 0x05,
            at_us: 1_000,
        }),
        1_000,
    );

    let stale_at_us = 2_000;
    let stale_recv_at_us = stale_at_us + DEFAULT_MAX_KEY_AGE_US + 10_000;
    let stale_fx = win.on_stream(
        1,
        StreamMessage::Key(KeyEvent::Down {
            usage: 0x04,
            at_us: stale_at_us,
        }),
        stale_recv_at_us,
    );
    assert!(stale_fx.release_all);
    assert!(win.is_resyncing());

    let fresh_fx = win.on_stream(
        1,
        StreamMessage::Key(KeyEvent::Down {
            usage: 0x06,
            at_us: stale_recv_at_us,
        }),
        stale_recv_at_us,
    );
    assert_eq!(fresh_fx.key_down, Some(0x06));
    assert_eq!(win.got_keys(), 3);

    let mut frame_keys = KeySet::new();
    assert_eq!(frame_keys.insert(0x05), Ok(true));
    assert_eq!(frame_keys.insert(0x06), Ok(true));
    let sync_fx = win.on_datagram(
        1,
        ContactFrame {
            epoch: 1,
            seq: 1,
            at_us: stale_recv_at_us,
            sent_keys: 3,
            contacts: Contacts::new(),
            buttons: Buttons::EMPTY,
            keys_held: frame_keys,
        },
    );

    assert_eq!(sync_fx.resync_keys.as_slice(), &[0x05]);
    assert_eq!(win.held_keys().as_slice(), &[0x05, 0x06]);
    assert!(!win.is_resyncing());
}

#[test]
fn receiver_clock_offset_resets_on_enter_and_tracks_positive_drift() {
    let mut win = ReceiverState::with_max_key_age_us(3);
    let _ = win.on_connect(1);
    let _ = win.on_stream(
        1,
        StreamMessage::Enter {
            epoch: 1,
            edge_pos: 0,
        },
        100,
    );

    let k1 = win.on_stream(
        1,
        StreamMessage::Key(KeyEvent::Down {
            usage: 0x04,
            at_us: 100,
        }),
        100,
    );
    assert_eq!(k1.key_down, Some(0x04));

    let _ = win.on_stream(
        1,
        StreamMessage::Key(KeyEvent::Up {
            usage: 0x04,
            at_us: 101,
        }),
        102,
    );
    let k2 = win.on_stream(
        1,
        StreamMessage::Key(KeyEvent::Down {
            usage: 0x05,
            at_us: 102,
        }),
        104,
    );
    assert_eq!(k2.key_down, Some(0x05));

    let _ = win.on_stream(
        1,
        StreamMessage::Key(KeyEvent::Up {
            usage: 0x05,
            at_us: 103,
        }),
        106,
    );
    let k3 = win.on_stream(
        1,
        StreamMessage::Key(KeyEvent::Down {
            usage: 0x06,
            at_us: 104,
        }),
        108,
    );
    assert_eq!(k3.key_down, Some(0x06));

    let _ = win.on_stream(1, StreamMessage::Leave { epoch: 1 }, 110);
    let _ = win.on_stream(
        1,
        StreamMessage::Enter {
            epoch: 2,
            edge_pos: 0,
        },
        120,
    );

    let after_idle = win.on_stream(
        1,
        StreamMessage::Key(KeyEvent::Down {
            usage: 0x07,
            at_us: 1_000,
        }),
        501_000,
    );
    assert_eq!(after_idle.key_down, Some(0x07));
    assert!(!after_idle.release_all);
}

#[test]
fn receiver_clock_offset_tracks_low_rate_positive_drift() {
    let mut win = ReceiverState::new();
    let _ = win.on_connect(1);
    let _ = win.on_stream(
        1,
        StreamMessage::Enter {
            epoch: 1,
            edge_pos: 0,
        },
        1_000,
    );

    let first = win.on_stream(
        1,
        StreamMessage::Key(KeyEvent::Down {
            usage: 0x04,
            at_us: 1_000,
        }),
        1_000,
    );
    assert_eq!(first.key_down, Some(0x04));

    let after_gap = win.on_stream(
        1,
        StreamMessage::Key(KeyEvent::Down {
            usage: 0x05,
            at_us: 60_001_000,
        }),
        60_007_000,
    );
    assert_eq!(after_gap.key_down, Some(0x05));
    assert!(!after_gap.release_all);

    let stalled = win.on_stream(
        1,
        StreamMessage::Key(KeyEvent::Down {
            usage: 0x06,
            at_us: 60_002_000,
        }),
        60_269_000,
    );
    assert_eq!(stalled.key_down, None);
    assert!(stalled.release_all);
}

#[test]
fn receiver_drift_allowance_is_capped_after_long_idle_gap() {
    let mut win = ReceiverState::new();
    let _ = win.on_connect(1);
    let _ = win.on_stream(
        1,
        StreamMessage::Enter {
            epoch: 1,
            edge_pos: 0,
        },
        1_000,
    );

    let first = win.on_stream(
        1,
        StreamMessage::Key(KeyEvent::Down {
            usage: 0x04,
            at_us: 1_000,
        }),
        1_000,
    );
    assert_eq!(first.key_down, Some(0x04));

    let thirty_min_us = 30 * 60 * 1_000_000;
    let stalled_after_idle = win.on_stream(
        1,
        StreamMessage::Key(KeyEvent::Down {
            usage: 0x05,
            at_us: 1_000 + thirty_min_us,
        }),
        1_000 + thirty_min_us + DEFAULT_MAX_KEY_AGE_US + 100_000,
    );
    assert_eq!(stalled_after_idle.key_down, None);
    assert!(stalled_after_idle.release_all);
}

#[test]
fn receiver_recovers_after_persistent_multi_hour_clock_drift() {
    let mut win = ReceiverState::new();
    let _ = win.on_connect(1);
    let _ = win.on_stream(
        1,
        StreamMessage::Enter {
            epoch: 1,
            edge_pos: 0,
        },
        1_000,
    );

    let first = win.on_stream(
        1,
        StreamMessage::Key(KeyEvent::Down {
            usage: 0x04,
            at_us: 1_000,
        }),
        1_000,
    );
    assert_eq!(first.key_down, Some(0x04));

    let two_hours_us = 2 * 3_600 * 1_000_000;
    let clock_drift_us = 360_000;
    let t0_sent = 1_000 + two_hours_us;
    let t0_recv = t0_sent + clock_drift_us;
    let initial_shift = win.on_stream(
        1,
        StreamMessage::Key(KeyEvent::Down {
            usage: 0x05,
            at_us: t0_sent,
        }),
        t0_recv,
    );
    assert!(initial_shift.release_all);

    let _ = win.on_stream(
        1,
        StreamMessage::Key(KeyEvent::Up {
            usage: 0x05,
            at_us: t0_sent + 100_000,
        }),
        t0_recv + 100_000,
    );

    let recovered = win.on_stream(
        1,
        StreamMessage::Key(KeyEvent::Down {
            usage: 0x06,
            at_us: t0_sent + 600_000,
        }),
        t0_recv + 600_000,
    );
    assert_eq!(recovered.key_down, Some(0x06));
    assert!(!recovered.release_all);
}
