#![cfg(windows)]
use featherdesk_platform::Size;
use featherdesk_platform::windows::letterbox;

fn s(width: u32, height: u32) -> Size {
    Size { width, height }
}

#[test]
fn wide_window_gets_side_bars() {
    let r = letterbox(s(1920, 1080), s(2000, 1080));
    assert_eq!((r.left, r.top, r.right, r.bottom), (40, 0, 1960, 1080));
}

#[test]
fn tall_window_gets_top_bars() {
    let r = letterbox(s(1920, 1080), s(1280, 1000));
    assert_eq!((r.left, r.top, r.right, r.bottom), (0, 140, 1280, 860));
}

#[test]
fn exact_fit_fills() {
    let r = letterbox(s(1280, 720), s(1280, 720));
    assert_eq!((r.left, r.top, r.right, r.bottom), (0, 0, 1280, 720));
}
