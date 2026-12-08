#![cfg(windows)]
//! Moves the real mouse cursor: ignored by default, run on purpose with
//! `cargo test -p featherdesk-platform --test win_input -- --include-ignored`.

use featherdesk_platform::windows::{D3DDevice, DxgiCapturer, Injected, Injector, set_dpi_aware};
use featherdesk_proto::InputEvent;
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, SetCursorPos};

#[test]
#[ignore = "moves the real cursor"]
fn moves_cursor() {
    set_dpi_aware();
    let device = D3DDevice::new().unwrap();
    let cap = DxgiCapturer::new(&device, 0).unwrap();
    let m = cap.desktop_rect().expect("desktop available");
    drop(cap);

    let mut before = POINT::default();
    unsafe { GetCursorPos(&mut before).unwrap() };
    let mut inj = Injector::new();
    assert_eq!(inj.inject(&InputEvent::MouseMove { x: 100, y: 100 }), Injected::Ignored, "no monitor yet");
    inj.set_monitor(m);
    assert_eq!(inj.inject(&InputEvent::MouseMove { x: 32768, y: 32768 }), Injected::Done);
    std::thread::sleep(std::time::Duration::from_millis(50));
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p).unwrap() };
    unsafe { SetCursorPos(before.x, before.y).unwrap() };
    let (cx, cy) = ((m.left + m.right) / 2, (m.top + m.bottom) / 2);
    assert!((p.x - cx).abs() <= 2 && (p.y - cy).abs() <= 2, "cursor at {:?}, want ({cx},{cy})", (p.x, p.y));
}
