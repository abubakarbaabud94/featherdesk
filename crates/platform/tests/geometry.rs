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

// Review fix: rotated monitors. Desktop Duplication returns the unrotated image
// plus a rotation; the picture we send must be upright.
use featherdesk_platform::{Rotation, oriented};

#[test]
fn rotation_from_dxgi_values() {
    assert_eq!(Rotation::from_dxgi(1), Rotation::None); // IDENTITY
    assert_eq!(Rotation::from_dxgi(2), Rotation::Cw90); // ROTATE90
    assert_eq!(Rotation::from_dxgi(3), Rotation::Cw180); // ROTATE180
    assert_eq!(Rotation::from_dxgi(4), Rotation::Cw270); // ROTATE270
    assert_eq!(Rotation::from_dxgi(0), Rotation::None); // UNSPECIFIED
}

#[test]
fn portrait_monitor_is_upright() {
    assert_eq!(oriented(s(1920, 1080), Rotation::Cw90), s(1080, 1920));
    assert_eq!(oriented(s(1920, 1080), Rotation::Cw270), s(1080, 1920));
    assert_eq!(oriented(s(1920, 1080), Rotation::Cw180), s(1920, 1080));
    assert_eq!(oriented(s(1920, 1080), Rotation::None), s(1920, 1080));
}
