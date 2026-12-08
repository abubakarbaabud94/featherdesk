use featherdesk_proto::*;

fn all_messages() -> Vec<Message> {
    vec![
        Message::Hello { version: PROTOCOL_VERSION },
        Message::VideoConfig { width: 1920, height: 1080 },
        Message::RequestKeyframe,
        Message::Bye { reason: "bye".into() },
    ]
}

#[test]
fn message_roundtrip() {
    for m in all_messages() {
        let enc = encode_message(&m);
        let (dec, consumed) = decode_message(&enc).unwrap();
        assert_eq!(dec, m);
        assert_eq!(consumed, enc.len());
    }
}

#[test]
fn two_messages_in_one_buffer() {
    let a = encode_message(&Message::RequestKeyframe);
    let b = encode_message(&Message::VideoConfig { width: 640, height: 360 });
    let mut buf = a.clone();
    buf.extend_from_slice(&b);
    let (m1, c1) = decode_message(&buf).unwrap();
    assert_eq!(m1, Message::RequestKeyframe);
    assert_eq!(c1, a.len());
    let (m2, c2) = decode_message(&buf[c1..]).unwrap();
    assert_eq!(m2, Message::VideoConfig { width: 640, height: 360 });
    assert_eq!(c2, b.len());
}

#[test]
fn partial_buffer_is_incomplete() {
    let enc = encode_message(&Message::Bye { reason: "closing".into() });
    assert_eq!(decode_message(&enc[..enc.len() - 1]), Err(ProtoError::Incomplete));
    assert_eq!(decode_message(&enc[..3]), Err(ProtoError::Incomplete));
}

#[test]
fn oversize_rejected() {
    let len = (MAX_MESSAGE_LEN + 1) as u32;
    let buf = len.to_le_bytes();
    assert_eq!(decode_message(&buf), Err(ProtoError::TooLarge(MAX_MESSAGE_LEN + 1)));
}

#[test]
fn garbage_is_malformed() {
    let mut buf = 4u32.to_le_bytes().to_vec();
    buf.extend_from_slice(&[0xFF; 4]);
    assert!(matches!(decode_message(&buf), Err(ProtoError::Malformed(_))));
}

#[test]
fn frame_roundtrip() {
    let f = VideoFrame { seq: 7, ts_us: 123_456, keyframe: true, data: vec![0, 0, 0, 1, 0x67] };
    assert_eq!(decode_frame(&encode_frame(&f)).unwrap(), f);
}

#[test]
fn input_messages_roundtrip() {
    let events = [
        InputEvent::MouseMove { x: 0, y: 65535 },
        InputEvent::MouseButton { button: MouseButton::Left, down: true },
        InputEvent::MouseButton { button: MouseButton::X2, down: false },
        InputEvent::Wheel { delta: -120, horizontal: false },
        InputEvent::Wheel { delta: 240, horizontal: true },
        InputEvent::Key { scan: 0x4B, extended: true, down: true },
        InputEvent::ReleaseAll,
    ];
    let mut msgs: Vec<Message> = events.iter().map(|e| Message::Input(*e)).collect();
    msgs.push(Message::InputBlocked);
    msgs.push(Message::RestartingElevated);
    msgs.push(Message::Auth { secret: [7; 16] });
    for m in msgs {
        let enc = encode_message(&m);
        let (dec, consumed) = decode_message(&enc).unwrap();
        assert_eq!(dec, m);
        assert_eq!(consumed, enc.len());
    }
}

#[test]
fn protocol_version_is_2() {
    assert_eq!(PROTOCOL_VERSION, 2);
}
