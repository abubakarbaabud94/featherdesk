use featherdesk_proto::*;

fn all_messages() -> Vec<Message> {
    vec![
        Message::Hello { version: PROTOCOL_VERSION },
        Message::VideoConfig { width: 1920, height: 1080 },
        Message::RequestKeyframe,
        Message::Bye { reason: "bye".into() },
        Message::Monitors {
            list: vec![
                MonitorInfo { width: 1920, height: 1080, primary: true },
                MonitorInfo { width: 1280, height: 1024, primary: false },
            ],
            current: 1,
        },
        Message::SelectMonitor { index: 1 },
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
fn protocol_version_is_4() {
    assert_eq!(PROTOCOL_VERSION, 4);
}

fn profile() -> Profile {
    Profile { github_id: 42, login: "helper".into(), name: Some("A Helper".into()), account_age_days: 400, avatar_png: vec![1, 2, 3] }
}

fn all_signals() -> Vec<Signal> {
    let addrs: Vec<std::net::SocketAddr> = vec!["192.168.1.5:5000".parse().unwrap(), "[fe80::1]:5000".parse().unwrap()];
    vec![
        Signal::Hello { version: SIGNAL_VERSION },
        Signal::Error { reason: "nope".into() },
        Signal::Register,
        Signal::PakeReply { req: 7, pake: vec![9; 33], confirm: [1; 32], fingerprint: [2; 32] },
        Signal::Abandon { req: 7 },
        Signal::Answer { req: 7, allow: true, addrs: addrs.clone() },
        Signal::Report { req: 7 },
        Signal::SessionOver { req: 7 },
        Signal::Registered { id: 123_456_789 },
        Signal::Request { req: 7, pake: vec![8; 33], controller: profile() },
        Signal::PakeConfirm { req: 7, confirm: [3; 32] },
        Signal::Cancelled { req: 7 },
        Signal::Resume { token: [4; 32] },
        Signal::StartLogin,
        Signal::Connect { id: 123_456_789, pake: vec![7; 33], addrs: addrs.clone() },
        Signal::ControllerConfirm { confirm: [5; 32] },
        Signal::Cancel,
        Signal::LoginCode { user_code: "ABCD-1234".into(), verification_uri: "https://github.com/login/device".into(), expires_in_s: 900 },
        Signal::LoggedIn { token: [6; 32], profile: profile() },
        Signal::LoginRequired,
        Signal::LoginFailed { reason: "expired".into() },
        Signal::NoSuchCode,
        Signal::Busy,
        Signal::Refused { reason: "limit".into() },
        Signal::ClientPake { pake: vec![6; 33], confirm: [7; 32], fingerprint: [8; 32] },
        Signal::Allowed { addrs: addrs.clone(), relay: Some(RelayTicket { port: 47101, token: [9; 16] }) },
        Signal::Allowed { addrs: addrs.clone(), relay: None },
        Signal::Punch { req: 7, addrs, relay: Some(RelayTicket { port: 47101, token: [10; 16] }) },
        Signal::Denied,
        Signal::Gone { reason: GoneReason::Closed },
        Signal::Gone { reason: GoneReason::WrongCode },
    ]
}

#[test]
fn signal_version_is_3() {
    assert_eq!(SIGNAL_VERSION, 3);
}

#[test]
fn signal_roundtrip() {
    for m in all_signals() {
        let enc = encode(&m);
        let (dec, used): (Signal, usize) = decode(&enc).unwrap();
        assert_eq!(dec, m);
        assert_eq!(used, enc.len());
    }
}
