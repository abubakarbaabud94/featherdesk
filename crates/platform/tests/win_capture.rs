#![cfg(windows)]
//! Needs an interactive desktop session (run from a normal logged-in user).

use featherdesk_platform::windows::{D3DDevice, DxgiCapturer, set_dpi_aware};
use featherdesk_platform::{CaptureEvent, Capturer, MAX_ENCODE_SIZE, Size, encode_size};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

#[test]
fn captures_primary() {
    set_dpi_aware();
    let native = unsafe {
        Size { width: GetSystemMetrics(SM_CXSCREEN) as u32, height: GetSystemMetrics(SM_CYSCREEN) as u32 }
    };
    let expected = encode_size(native, MAX_ENCODE_SIZE);
    let device = D3DDevice::new().unwrap();
    let mut cap = DxgiCapturer::new(&device, 0).unwrap();
    assert_eq!(cap.size(), expected);
    for _ in 0..20 {
        if let CaptureEvent::Frame(f) = cap.next(500).unwrap() {
            assert_eq!(f.size, expected);
            return;
        }
    }
    panic!("no frame within 20 attempts");
}
