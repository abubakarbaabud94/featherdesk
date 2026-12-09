//! Display scaling: the client's windows are laid out at 96 DPI (100 %) and
//! scaled to the system DPI, with a Segoe UI font made for that DPI (the stock
//! GUI font grows with scaling while fixed layouts did not).

use std::sync::OnceLock;

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    CreateFontW, FONT_CHARSET, FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION, FONT_QUALITY, HFONT,
};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem};
use windows::Win32::UI::WindowsAndMessaging::{WINDOW_EX_STYLE, WINDOW_STYLE};
use windows::core::w;

/// The scales the layout tests check: 100, 125, 150 and 200 %.
#[cfg(test)]
pub const SCALES: [u32; 4] = [96, 120, 144, 192];

/// The system DPI (the windows open on the main display).
pub fn system() -> u32 {
    unsafe { GetDpiForSystem() }
}

/// `v` pixels at 100 %, at `dpi`.
pub fn px(v: i32, dpi: u32) -> i32 {
    ((v as i64 * dpi as i64 + 48) / 96) as i32
}

/// `[x, y, w, h]` at 100 %, at `dpi`.
pub fn rect(r: [i32; 4], dpi: u32) -> [i32; 4] {
    r.map(|v| px(v, dpi))
}

/// The outer size of a window whose client area is `w`×`h` at 100 %.
pub fn window_size(w: i32, h: i32, style: WINDOW_STYLE, ex: WINDOW_EX_STYLE, dpi: u32) -> (i32, i32) {
    let mut r = RECT { left: 0, top: 0, right: px(w, dpi), bottom: px(h, dpi) };
    unsafe {
        let _ = AdjustWindowRectExForDpi(&mut r, style, false, ex, dpi);
    }
    (r.right - r.left, r.bottom - r.top)
}

/// Segoe UI, `height` pixels at 100 % (negative: character height).
fn font(height: i32, weight: i32, dpi: u32) -> HFONT {
    unsafe {
        CreateFontW(
            px(height, dpi),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            FONT_CHARSET(1), // DEFAULT_CHARSET
            FONT_OUTPUT_PRECISION(0),
            FONT_CLIP_PRECISION(0),
            FONT_QUALITY(5), // ClearType
            0,
            w!("Segoe UI"),
        )
    }
}

/// The text font at `dpi`: Segoe UI 9 pt, the Windows UI font.
pub fn text_font(dpi: u32) -> HFONT {
    font(-12, 400, dpi)
}

/// The code's font at `dpi`.
pub fn big_font(dpi: u32) -> HFONT {
    font(30, 700, dpi)
}

/// The fonts at the system DPI, made once for the life of the process.
pub fn text() -> HFONT {
    static F: OnceLock<usize> = OnceLock::new();
    HFONT(*F.get_or_init(|| text_font(system()).0 as usize) as *mut _)
}

pub fn big() -> HFONT {
    static F: OnceLock<usize> = OnceLock::new();
    HFONT(*F.get_or_init(|| big_font(system()).0 as usize) as *mut _)
}

/// The width of `s` in the text font at `dpi`.
#[cfg(test)]
fn width(s: &str, dpi: u32) -> i32 {
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::Graphics::Gdi::{CreateCompatibleDC, DeleteDC, DeleteObject, GetTextExtentPoint32W, SelectObject};
    unsafe {
        let dc = CreateCompatibleDC(None);
        let f = text_font(dpi);
        let old = SelectObject(dc, f.into());
        let wide: Vec<u16> = s.encode_utf16().collect();
        let mut size = SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &wide, &mut size);
        SelectObject(dc, old);
        let _ = DeleteObject(f.into());
        let _ = DeleteDC(dc);
        size.cx
    }
}

/// Whether `s`, wrapped at spaces, fits in `lines` lines of `w` pixels (100 %).
#[cfg(test)]
pub fn fits_lines(s: &str, w: i32, lines: usize, dpi: u32) -> bool {
    let w = px(w, dpi);
    let mut used = 1;
    let mut line = String::new();
    for word in s.split(' ') {
        let candidate = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
        if width(&candidate, dpi) <= w {
            line = candidate;
        } else {
            if width(word, dpi) > w {
                return false;
            }
            used += 1;
            line = word.to_string();
        }
    }
    used <= lines
}

/// Whether `s` fits on a button `w` pixels wide (100 %), with its border.
#[cfg(test)]
pub fn fits_button(s: &str, w: i32, dpi: u32) -> bool {
    width(s, dpi) + px(16, dpi) <= px(w, dpi)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn px_scales_and_rounds() {
        assert_eq!(px(16, 96), 16);
        assert_eq!(px(16, 144), 24);
        assert_eq!(px(30, 120), 38); // 37.5 rounds up
    }

    #[test]
    fn text_grows_with_scaling() {
        assert!(width("Izinkan", 144) > width("Izinkan", 96));
    }
}
