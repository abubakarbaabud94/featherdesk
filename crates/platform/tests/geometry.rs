use featherdesk_platform::{MAX_ENCODE_SIZE as MAX, Size, encode_size};

fn s(width: u32, height: u32) -> Size {
    Size { width, height }
}

#[test]
fn fits_1080p_unchanged() {
    assert_eq!(encode_size(s(1920, 1080), MAX), s(1920, 1080));
}

#[test]
fn small_unchanged_but_even() {
    assert_eq!(encode_size(s(1366, 768), MAX), s(1366, 768));
    assert_eq!(encode_size(s(1365, 767), MAX), s(1364, 766));
}

#[test]
fn tall_aspect() {
    assert_eq!(encode_size(s(1920, 1200), MAX), s(1728, 1080));
}

#[test]
fn uhd_downscaled() {
    assert_eq!(encode_size(s(3840, 2160), MAX), s(1920, 1080));
    assert_eq!(encode_size(s(2560, 1600), MAX), s(1728, 1080));
}

#[test]
fn portrait() {
    assert_eq!(encode_size(s(1080, 1920), MAX), s(606, 1080));
}
