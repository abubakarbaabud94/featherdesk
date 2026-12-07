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
