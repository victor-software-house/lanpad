use lanpad_protocol::protocol::{
    Buttons, CodecError, Contact, ContactFrame, Contacts, Decode, Encode, KeyEvent, KeySet,
    MAX_CONTACTS, MAX_HELD_KEYS, MouseButton, PROTOCOL_VERSION, PadSize, ReturnRequest, Screen,
    Setup, StreamMessage,
};

#[test]
fn setup_hello_roundtrip() {
    let msg = Setup::Hello {
        version: PROTOCOL_VERSION,
        screen: Screen {
            width: 3456,
            height: 2234,
        },
        pad: PadSize {
            width: 1600,
            height: 1140,
        },
    };
    let bytes = msg.to_bytes();
    assert_eq!(Setup::decode(&bytes), Ok(msg));
}

#[test]
fn stream_enter_roundtrip() {
    let msg = StreamMessage::Enter {
        epoch: 7,
        edge_pos: 32_768,
    };
    let bytes = msg.to_bytes();
    assert_eq!(StreamMessage::decode(&bytes), Ok(msg));
}

#[test]
fn stream_leave_roundtrip() {
    let msg = StreamMessage::Leave { epoch: 8 };
    let bytes = msg.to_bytes();
    assert_eq!(StreamMessage::decode(&bytes), Ok(msg));
}

#[test]
fn stream_key_down_and_up_roundtrip() {
    let down = KeyEvent::Down {
        usage: 0x04,
        at_us: 1_234_567,
    };
    assert_eq!(down.usage(), 0x04);
    assert_eq!(down.at_us(), 1_234_567);
    assert_eq!(KeyEvent::decode(&down.to_bytes()), Ok(down));
    assert_eq!(
        StreamMessage::decode(&StreamMessage::Key(down).to_bytes()),
        Ok(StreamMessage::Key(down))
    );

    let up = KeyEvent::Up {
        usage: 0x04,
        at_us: 1_250_000,
    };
    assert_eq!(up.usage(), 0x04);
    assert_eq!(up.at_us(), 1_250_000);
    assert_eq!(KeyEvent::decode(&up.to_bytes()), Ok(up));
    assert_eq!(
        StreamMessage::decode(&StreamMessage::Key(up).to_bytes()),
        Ok(StreamMessage::Key(up))
    );
}

#[test]
fn stream_buttons_pointer_and_wheel_roundtrip() {
    let left = StreamMessage::Button {
        button: MouseButton::Left,
        pressed: true,
        at_us: 100,
    };
    let right = StreamMessage::Button {
        button: MouseButton::Right,
        pressed: false,
        at_us: 200,
    };
    let middle = StreamMessage::Button {
        button: MouseButton::Middle,
        pressed: true,
        at_us: 300,
    };
    let back = StreamMessage::Button {
        button: MouseButton::Back,
        pressed: true,
        at_us: 400,
    };
    let forward = StreamMessage::Button {
        button: MouseButton::Forward,
        pressed: false,
        at_us: 500,
    };
    let pointer = StreamMessage::PointerMove {
        dx: -42,
        dy: 19,
        at_us: 600,
    };
    let wheel = StreamMessage::Wheel {
        dx: 0,
        dy: -120,
        at_us: 700,
    };

    assert_eq!(StreamMessage::decode(&left.to_bytes()), Ok(left));
    assert_eq!(StreamMessage::decode(&right.to_bytes()), Ok(right));
    assert_eq!(StreamMessage::decode(&middle.to_bytes()), Ok(middle));
    assert_eq!(StreamMessage::decode(&back.to_bytes()), Ok(back));
    assert_eq!(StreamMessage::decode(&forward.to_bytes()), Ok(forward));
    assert_eq!(StreamMessage::decode(&pointer.to_bytes()), Ok(pointer));
    assert_eq!(StreamMessage::decode(&wheel.to_bytes()), Ok(wheel));
}

#[test]
fn return_request_roundtrip() {
    let req = ReturnRequest {
        epoch: 42,
        edge_pos: 16_384,
    };
    let bytes = req.to_bytes();
    assert_eq!(ReturnRequest::decode(&bytes), Ok(req));
}

#[test]
fn contact_frame_roundtrip_and_compact_wire_size() {
    let mut contacts = Contacts::new();
    assert_eq!(
        contacts.try_push(Contact {
            id: 1,
            x: 12_000,
            y: 34_000,
        }),
        Ok(())
    );
    assert_eq!(
        contacts.try_push(Contact {
            id: 2,
            x: 22_000,
            y: 35_000,
        }),
        Ok(())
    );
    let mut keys_held = KeySet::new();
    assert_eq!(keys_held.insert(0xe0), Ok(true));
    assert_eq!(keys_held.insert(0x06), Ok(true));

    let mut buttons = Buttons::EMPTY;
    buttons.insert(Buttons::LEFT);
    buttons.insert(Buttons::BACK);

    let frame = ContactFrame {
        epoch: 3,
        seq: 99,
        at_us: 9_876_543,
        sent_keys: 4,
        contacts,
        buttons,
        keys_held,
    };
    let bytes = frame.to_bytes();
    assert_eq!(bytes.len(), 42);
    assert_eq!(ContactFrame::decode(&bytes), Ok(frame));
}

#[test]
fn contact_frame_empty_size_is_minimal() {
    let frame = ContactFrame {
        epoch: 1,
        seq: 1,
        at_us: 100,
        sent_keys: 0,
        contacts: Contacts::new(),
        buttons: Buttons::EMPTY,
        keys_held: KeySet::new(),
    };
    let bytes = frame.to_bytes();
    assert_eq!(bytes.len(), 28);
    assert_eq!(ContactFrame::decode(&bytes), Ok(frame));
}

#[test]
fn decode_rejects_empty_and_truncated_buffers() {
    assert_eq!(Setup::decode(&[]), Err(CodecError::UnexpectedEof));
    assert_eq!(KeyEvent::decode(&[3, 4]), Err(CodecError::UnexpectedEof));
    assert_eq!(
        StreamMessage::decode(&[1, 0]),
        Err(CodecError::UnexpectedEof)
    );
    assert_eq!(
        ReturnRequest::decode(&[1, 0]),
        Err(CodecError::UnexpectedEof)
    );
    assert_eq!(
        ContactFrame::decode(&[1, 0, 0]),
        Err(CodecError::UnexpectedEof)
    );
}

#[test]
fn decode_rejects_unknown_tags() {
    assert_eq!(
        Setup::decode(&[99]),
        Err(CodecError::UnknownTag { tag: 99 })
    );
    assert_eq!(
        KeyEvent::decode(&[99]),
        Err(CodecError::UnknownTag { tag: 99 })
    );
    assert_eq!(
        StreamMessage::decode(&[99]),
        Err(CodecError::UnknownTag { tag: 99 })
    );
    assert_eq!(
        StreamMessage::decode(&[5, 99, 1, 0, 0, 0, 0, 0, 0, 0, 0]),
        Err(CodecError::UnknownTag { tag: 99 })
    );
    assert_eq!(
        ReturnRequest::decode(&[99]),
        Err(CodecError::UnknownTag { tag: 99 })
    );
    assert_eq!(
        ContactFrame::decode(&[99]),
        Err(CodecError::UnknownTag { tag: 99 })
    );
}

#[test]
fn decode_rejects_trailing_bytes() {
    let mut setup_bytes = Setup::Hello {
        version: PROTOCOL_VERSION,
        screen: Screen {
            width: 1920,
            height: 1080,
        },
        pad: PadSize {
            width: 1200,
            height: 800,
        },
    }
    .to_bytes();
    setup_bytes.push(0xaa);
    assert_eq!(
        Setup::decode(&setup_bytes),
        Err(CodecError::TrailingBytes { count: 1 })
    );

    let mut req_bytes = ReturnRequest {
        epoch: 1,
        edge_pos: 2,
    }
    .to_bytes();
    req_bytes.extend_from_slice(&[1, 2]);
    assert_eq!(
        ReturnRequest::decode(&req_bytes),
        Err(CodecError::TrailingBytes { count: 2 })
    );
}

#[test]
fn decode_rejects_invalid_bool_and_reserved_buttons() {
    assert_eq!(
        StreamMessage::decode(&[5, 1, 2, 0, 0, 0, 0, 0, 0, 0, 0]),
        Err(CodecError::MalformedField)
    );
    assert_eq!(
        Buttons::from_bits(0b1110_0000),
        Err(CodecError::MalformedField)
    );

    let mut frame_bytes = ContactFrame {
        epoch: 1,
        seq: 1,
        at_us: 1,
        sent_keys: 0,
        contacts: Contacts::new(),
        buttons: Buttons::EMPTY,
        keys_held: KeySet::new(),
    }
    .to_bytes();
    frame_bytes[26] = 0b1000_0000;
    assert_eq!(
        ContactFrame::decode(&frame_bytes),
        Err(CodecError::MalformedField)
    );
}

#[test]
fn decode_rejects_excess_and_non_canonical_contacts() {
    let too_many = vec![Contact { id: 1, x: 0, y: 0 }; MAX_CONTACTS + 1];
    assert_eq!(
        Contacts::from_slice(&too_many),
        Err(CodecError::DuplicateEntry)
    );

    let unique_six = [
        Contact { id: 1, x: 0, y: 0 },
        Contact { id: 2, x: 0, y: 0 },
        Contact { id: 3, x: 0, y: 0 },
        Contact { id: 4, x: 0, y: 0 },
        Contact { id: 5, x: 0, y: 0 },
        Contact { id: 6, x: 0, y: 0 },
    ];
    assert_eq!(
        Contacts::from_slice(&unique_six),
        Err(CodecError::OverCapacity {
            count: 6,
            max: MAX_CONTACTS,
        })
    );

    let mut raw = vec![1];
    raw.extend_from_slice(&1_u64.to_le_bytes());
    raw.extend_from_slice(&1_u32.to_le_bytes());
    raw.extend_from_slice(&1_u64.to_le_bytes());
    raw.extend_from_slice(&0_u32.to_le_bytes());
    raw.push(6);
    assert_eq!(
        ContactFrame::decode(&raw),
        Err(CodecError::OverCapacity {
            count: 6,
            max: MAX_CONTACTS,
        })
    );
}

#[test]
fn decode_rejects_excess_or_unsorted_keys() {
    let mut raw_unsorted = vec![1];
    raw_unsorted.extend_from_slice(&1_u64.to_le_bytes());
    raw_unsorted.extend_from_slice(&1_u32.to_le_bytes());
    raw_unsorted.extend_from_slice(&1_u64.to_le_bytes());
    raw_unsorted.extend_from_slice(&0_u32.to_le_bytes());
    raw_unsorted.push(0);
    raw_unsorted.push(0);
    raw_unsorted.push(2);
    raw_unsorted.extend_from_slice(&10_u16.to_le_bytes());
    raw_unsorted.extend_from_slice(&10_u16.to_le_bytes());
    assert_eq!(
        ContactFrame::decode(&raw_unsorted),
        Err(CodecError::MalformedField)
    );

    let mut raw_excess = vec![1];
    raw_excess.extend_from_slice(&1_u64.to_le_bytes());
    raw_excess.extend_from_slice(&1_u32.to_le_bytes());
    raw_excess.extend_from_slice(&1_u64.to_le_bytes());
    raw_excess.extend_from_slice(&0_u32.to_le_bytes());
    raw_excess.push(0);
    raw_excess.push(0);
    raw_excess.push(33);
    assert_eq!(
        ContactFrame::decode(&raw_excess),
        Err(CodecError::OverCapacity {
            count: 33,
            max: MAX_HELD_KEYS,
        })
    );
}

#[test]
fn collections_and_buttons_operations_work() {
    let mut contacts = Contacts::new();
    assert_eq!(
        contacts.try_push(Contact {
            id: 1,
            x: 10,
            y: 20,
        }),
        Ok(())
    );
    assert_eq!(
        contacts.try_push(Contact {
            id: 2,
            x: 30,
            y: 40,
        }),
        Ok(())
    );
    assert!(contacts.remove_id(1));
    assert!(!contacts.remove_id(99));
    assert_eq!(contacts.len(), 1);
    contacts.clear();
    assert!(contacts.is_empty());

    let mut keys = KeySet::new();
    assert_eq!(keys.insert(20), Ok(true));
    assert_eq!(keys.insert(10), Ok(true));
    assert_eq!(keys.insert(20), Ok(false));
    assert_eq!(keys.as_slice(), &[10, 20]);
    assert!(keys.remove(10));
    assert!(!keys.remove(10));
    assert_eq!(keys.as_slice(), &[20]);

    let mut buttons = Buttons::EMPTY;
    buttons.insert(MouseButton::Left.mask());
    buttons.insert(MouseButton::Middle.mask());
    assert_eq!(
        buttons.bits(),
        Buttons::LEFT.bits() | Buttons::MIDDLE.bits()
    );
    buttons.remove(Buttons::LEFT);
    assert_eq!(buttons, Buttons::MIDDLE);
}

#[test]
fn codec_error_display_strings_are_non_empty() {
    assert_eq!(
        CodecError::UnexpectedEof.to_string(),
        "unexpected end of wire message"
    );
    assert_eq!(
        CodecError::TrailingBytes { count: 2 }.to_string(),
        "unexpected 2 trailing byte(s) after message"
    );
    assert_eq!(
        CodecError::UnknownTag { tag: 9 }.to_string(),
        "unknown message tag 9"
    );
    assert_eq!(
        CodecError::OverCapacity { count: 9, max: 5 }.to_string(),
        "count 9 exceeds maximum 5"
    );
    assert_eq!(
        CodecError::DuplicateEntry.to_string(),
        "duplicate entry in bounded collection"
    );
    assert_eq!(
        CodecError::MalformedField.to_string(),
        "malformed or non-canonical wire field"
    );
}
