//! The request dialog: who wants to connect, Allow / Deny / Report.

use std::cell::RefCell;

use anyhow::{Context, Result};
use featherdesk_proto::Profile;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, COLOR_WINDOW, CreateDIBSection, DEFAULT_GUI_FONT, DIB_RGB_COLORS, DeleteObject,
    GetDC, GetStockObject, HBITMAP, HBRUSH, ReleaseDC,
};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

/// "new account (3 days old)", "account 5 months old", "account 3 years old".
pub fn age_text(days: u32) -> String {
    let plural = |n: u32, unit: &str| if n == 1 { format!("1 {unit}") } else { format!("{n} {unit}s") };
    if days < 30 {
        format!("new account ({} old)", plural(days, "day"))
    } else if days < 365 {
        format!("account {} old", plural(days / 30, "month"))
    } else {
        format!("account {} old", plural(days / 365, "year"))
    }
}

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
        let mut r = RECT { left: 0, top: 0, right: 400, bottom: 190 };
        let _ = AdjustWindowRect(&mut r, style, false);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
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
        let font = GetStockObject(DEFAULT_GUI_FONT);
        let child = |class: PCWSTR, text: &str, style: WINDOW_STYLE, x, y, w, h, id: usize| {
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
        let pic = child(w!("STATIC"), "", WINDOW_STYLE(0x0E /* SS_BITMAP */), 16, 16, AVATAR as i32, AVATAR as i32, 0)?;
        if let Some(b) = bmp {
            SendMessageW(pic, STM_SETIMAGE, Some(WPARAM(IMAGE_BITMAP.0 as usize)), Some(LPARAM(b.0 as isize)));
        }
        let who = match &profile.name {
            Some(n) if !n.is_empty() => format!("@{} ({n})", profile.login),
            _ => format!("@{}", profile.login),
        };
        let none = WINDOW_STYLE(0);
        child(w!("STATIC"), &who, none, 96, 16, 288, 18, 0)?;
        child(w!("STATIC"), &age_text(profile.account_age_days), none, 96, 36, 288, 18, 0)?;
        child(w!("STATIC"), "wants to see and control this computer.", none, 96, 56, 288, 18, 0)?;
        child(w!("STATIC"), "Don't allow people you don't know.", none, 16, 100, 368, 18, 0)?;
        let btn = WINDOW_STYLE(BS_PUSHBUTTON as u32);
        child(w!("BUTTON"), "Allow", btn, 16, 140, 110, 32, ID_ALLOW)?;
        let deny = child(w!("BUTTON"), "Deny", WINDOW_STYLE(BS_DEFPUSHBUTTON as u32), 145, 140, 110, 32, ID_DENY)?;
        child(w!("BUTTON"), "Report", btn, 274, 140, 110, 32, ID_REPORT)?;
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

    #[test]
    fn age_text_buckets() {
        assert_eq!(age_text(3), "new account (3 days old)");
        assert_eq!(age_text(1), "new account (1 day old)");
        assert_eq!(age_text(150), "account 5 months old");
        assert_eq!(age_text(40), "account 1 month old");
        assert_eq!(age_text(1100), "account 3 years old");
        assert_eq!(age_text(400), "account 1 year old");
    }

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
