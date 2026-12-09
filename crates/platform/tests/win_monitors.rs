#![cfg(windows)]
//! Needs an interactive desktop session (run from a normal logged-in user).

use featherdesk_platform::windows::{D3DDevice, list_monitors, set_dpi_aware};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

#[test]
fn list_monitors_finds_the_primary() {
    set_dpi_aware();
    let device = D3DDevice::new().unwrap();
    let list = list_monitors(&device).unwrap();
    assert!(!list.is_empty());
    let primary: Vec<_> = list.iter().filter(|m| m.primary).collect();
    assert_eq!(primary.len(), 1, "{list:?}");
    let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN) as u32, GetSystemMetrics(SM_CYSCREEN) as u32) };
    assert_eq!((primary[0].width, primary[0].height), (w, h));
}
