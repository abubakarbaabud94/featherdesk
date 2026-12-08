#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

pub const MAX_ENCODE_SIZE: Size = Size { width: 1920, height: 1080 };

/// The size a screen of `native` pixels is encoded at: fits inside `max`,
/// keeps the aspect ratio, never upscales, and has even sides (H.264 with
/// 4:2:0 chroma needs even dimensions).
pub fn encode_size(native: Size, max: Size) -> Size {
    let (w, h) = (native.width as u64, native.height as u64);
    let (mw, mh) = (max.width as u64, max.height as u64);
    let (w, h) = if w <= mw && h <= mh {
        (w, h)
    } else if w * mh > h * mw {
        (mw, h * mw / w) // width is the limit
    } else {
        (w * mh / h, mh) // height is the limit
    };
    Size { width: (w as u32) & !1, height: (h as u32) & !1 }
}

/// How a monitor is turned, clockwise, as Desktop Duplication reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rotation {
    None,
    Cw90,
    Cw180,
    Cw270,
}

impl Rotation {
    /// From a `DXGI_MODE_ROTATION` value (0 unspecified, 1 identity, 2/3/4 = 90/180/270).
    pub fn from_dxgi(v: i32) -> Rotation {
        match v {
            2 => Rotation::Cw90,
            3 => Rotation::Cw180,
            4 => Rotation::Cw270,
            _ => Rotation::None,
        }
    }
}

/// The upright size of a duplicated image of `native` (unrotated) pixels.
pub fn oriented(native: Size, rotation: Rotation) -> Size {
    match rotation {
        Rotation::Cw90 | Rotation::Cw270 => Size { width: native.height, height: native.width },
        Rotation::None | Rotation::Cw180 => native,
    }
}

/// A rectangle in virtual-desktop pixels; `right`/`bottom` are exclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Maps a point given as 0..=65535 across `monitor` to `SendInput` absolute
/// coordinates: 0..=65535 across `desk`, the whole virtual screen.
pub fn to_virtual_desk(x: u16, y: u16, monitor: Rect, desk: Rect) -> (i32, i32) {
    fn axis(v: u16, lo: i32, hi: i32, desk_lo: i32, desk_hi: i32) -> i32 {
        let span = (hi - lo - 1).max(0) as i64;
        let px = lo as i64 + v as i64 * span / 65535;
        let desk_span = (desk_hi - desk_lo - 1).max(1) as i64;
        ((px - desk_lo as i64) * 65535 / desk_span).clamp(0, 65535) as i32
    }
    (
        axis(x, monitor.left, monitor.right, desk.left, desk.right),
        axis(y, monitor.top, monitor.bottom, desk.top, desk.bottom),
    )
}
