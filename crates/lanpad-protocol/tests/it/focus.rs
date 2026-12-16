use lanpad_protocol::focus::{
    CursorAction, Effects, FocusEvent, FocusMachine, FocusOwner, ReceiverState,
};
use lanpad_protocol::protocol::{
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
