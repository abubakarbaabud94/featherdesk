//! The request dialog: who wants to connect, Allow / Deny / Report.

use std::cell::RefCell;

use anyhow::{Context, Result};
use featherdesk_proto::Profile;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, COLOR_WINDOW, CreateDIBSection, DIB_RGB_COLORS, DeleteObject, GetDC, HBITMAP,
    HBRUSH, ReleaseDC,
};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use crate::dpi;
use crate::text::{T, age_text, lang, tr};

/// The layout at 100 % scaling: text lines beside the picture, the wide
/// warning line, and the three buttons.
const CLIENT: (i32, i32) = (400, 190);
const TEXT_W: i32 = 288;
const WIDE_W: i32 = 368;
const BUTTON_W: i32 = 110;

const AVATAR: u32 = 64;

/// Decodes the avatar (PNG or JPEG) into a 64×64 bitmap with WIC.
pub fn decode_avatar(image: &[u8]) -> Option<HBITMAP> {
    if image.is_empty() {
        return None;
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let f: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let stream = f.CreateStream().ok()?;
        stream.InitializeFromMemory(image).ok()?;
        let dec = f.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand).ok()?;
        let frame = dec.GetFrame(0).ok()?;
        let scaler = f.CreateBitmapScaler().ok()?;
        scaler.Initialize(&frame, AVATAR, AVATAR, WICBitmapInterpolationModeFant).ok()?;
        let conv = f.CreateFormatConverter().ok()?;
        conv.Initialize(&scaler, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).ok()?;
        let mut px = vec![0u8; (AVATAR * AVATAR * 4) as usize];
        conv.CopyPixels(std::ptr::null(), AVATAR * 4, &mut px).ok()?;

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: AVATAR as i32,
                biHeight: -(AVATAR as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let hdc = GetDC(None);
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0);
        ReleaseDC(None, hdc);
        let bmp = bmp.ok()?;
        std::ptr::copy_nonoverlapping(px.as_ptr(), bits as *mut u8, px.len());
        Some(bmp)
    }
}

pub const ID_ALLOW: usize = 201;
pub const ID_DENY: usize = 202;
pub const ID_REPORT: usize = 203;
pub const TITLE: &str = "featherdesk request";

/// What the user chose in the dialog.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Choice {
    Allow,
    Deny,
    Report,
}

thread_local! {
    static ON_CHOICE: RefCell<Option<Box<dyn Fn(Choice)>>> = RefCell::new(None);
    static OPEN: RefCell<Option<(HWND, Option<HBITMAP>)>> = RefCell::new(None);
}

fn choose(c: Choice) {
    close();
    ON_CHOICE.with(|f| {
        if let Some(f) = f.borrow().as_ref() {
            f(c);
        }
    });
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => match wparam.0 & 0xFFFF {
            ID_ALLOW => choose(Choice::Allow),
            ID_DENY | 2 /* IDCANCEL: Esc */ => choose(Choice::Deny),
            ID_REPORT => choose(Choice::Report),
            _ => {}
        },
        // Closing the dialog is Deny.
        WM_CLOSE => choose(Choice::Deny),
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
    LRESULT(0)
}

/// Shows the request (replacing any open one). `on_choice` runs once, on the
/// window thread, when the user answers.
pub fn show(profile: &Profile, on_choice: impl Fn(Choice) + 'static) -> Result<()> {
    close();
    ON_CHOICE.with(|f| *f.borrow_mut() = Some(Box::new(on_choice)));
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("featherdesk.request");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as usize as *mut _),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU;
        let dpi = dpi::system();
        let (w, h) = dpi::window_size(CLIENT.0, CLIENT.1, style, WS_EX_TOPMOST | WS_EX_DLGMODALFRAME, dpi);
        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_DLGMODALFRAME,
            class,
            &HSTRING::from(TITLE),
            style | WS_VISIBLE,
            (sw - w) / 2,
            (sh - h) / 2,
            w,
            h,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .context("CreateWindowExW failed")?;
        featherdesk_platform::windows::set_app_icon(hwnd);
        let font = dpi::text();
        let child = |class: PCWSTR, text: &str, style: WINDOW_STYLE, r: [i32; 4], id: usize| {
            let [x, y, w, h] = dpi::rect(r, dpi);
            let c = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                &HSTRING::from(text),
                style | WS_CHILD | WS_VISIBLE,
                x,
                y,
                w,
                h,
                Some(hwnd),
                Some(HMENU(id as *mut _)),
                Some(instance.into()),
                None,
            );
            if let Ok(c) = c {
                SendMessageW(c, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            }
            c
        };
        let bmp = decode_avatar(&profile.avatar_png);
        let pic = child(w!("STATIC"), "", WINDOW_STYLE(0x0E /* SS_BITMAP */), [16, 16, AVATAR as i32, AVATAR as i32], 0)?;
        if let Some(b) = bmp {
            SendMessageW(pic, STM_SETIMAGE, Some(WPARAM(IMAGE_BITMAP.0 as usize)), Some(LPARAM(b.0 as isize)));
        }
        let who = match &profile.name {
            Some(n) if !n.is_empty() => format!("@{} ({n})", profile.login),
            _ => format!("@{}", profile.login),
        };
        let none = WINDOW_STYLE(0);
        child(w!("STATIC"), &who, none, [96, 16, TEXT_W, 18], 0)?;
        child(w!("STATIC"), &age_text(lang(), profile.account_age_days), none, [96, 36, TEXT_W, 18], 0)?;
        child(w!("STATIC"), tr(lang(), T::WantsControl), none, [96, 56, TEXT_W, 18], 0)?;
        child(w!("STATIC"), tr(lang(), T::DontAllow), none, [16, 100, WIDE_W, 18], 0)?;
        let btn = WINDOW_STYLE(BS_PUSHBUTTON as u32);
        child(w!("BUTTON"), tr(lang(), T::Allow), btn, [16, 140, BUTTON_W, 32], ID_ALLOW)?;
        let deny = child(w!("BUTTON"), tr(lang(), T::Deny), WINDOW_STYLE(BS_DEFPUSHBUTTON as u32), [145, 140, BUTTON_W, 32], ID_DENY)?;
        child(w!("BUTTON"), tr(lang(), T::Report), btn, [274, 140, BUTTON_W, 32], ID_REPORT)?;
        let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(deny));
        let _ = SetForegroundWindow(hwnd);
        OPEN.with(|o| *o.borrow_mut() = Some((hwnd, bmp)));
    }
    Ok(())
}

/// Closes the dialog without an answer (the request went away).
pub fn close() {
    if let Some((hwnd, bmp)) = OPEN.with(|o| o.borrow_mut().take()) {
        unsafe {
            let _ = DestroyWindow(hwnd);
            if let Some(b) = bmp {
                let _ = DeleteObject(b.into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG_1X1: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01,
        0x00, 0x00, 0x00, 0x01, 0x08, 0x00, 0x00, 0x00, 0x00, 0x3A, 0x7E, 0x9B, 0x55, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41,
        0x54, 0x78, 0x9C, 0x63, 0x68, 0x00, 0x00, 0x00, 0x82, 0x00, 0x81, 0x77, 0xCD, 0x72, 0xB6, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    #[test]
    fn decode_avatar_reads_png() {
        let bmp = decode_avatar(PNG_1X1).expect("a valid PNG decodes");
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::DeleteObject(bmp.into());
        }
    }

    #[test]
    fn decode_avatar_rejects_garbage() {
        assert!(decode_avatar(b"not a png").is_none());
        assert!(decode_avatar(&[]).is_none());
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    use crate::dpi::{fits_button, fits_lines, SCALES};
    use crate::text::Lang;

    #[test]
    fn texts_fit_at_every_scale() {
        for dpi in SCALES {
            for lang in [Lang::En, Lang::Id] {
                let line = |s: &str, w| assert!(fits_lines(s, w, 1, dpi), "{s:?} at {dpi} dpi");
                line("@a-rather-long-login (A Rather Long Name)", TEXT_W);
                for days in [5, 200, 800] {
                    line(&age_text(lang, days), TEXT_W);
                }
                line(tr(lang, T::WantsControl), TEXT_W);
                line(tr(lang, T::DontAllow), WIDE_W);
                for t in [T::Allow, T::Deny, T::Report] {
                    assert!(fits_button(tr(lang, t), BUTTON_W, dpi), "{t:?} {lang:?} at {dpi}");
                }
            }
        }
    }
}
