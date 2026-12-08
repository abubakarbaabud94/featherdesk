//! The client's small status window: what is happening, "Restart as
//! administrator" and "Stop".

use std::cell::RefCell;

use anyhow::{Context, Result};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, GetStockObject, DEFAULT_GUI_FONT, HBRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, w};

/// Network thread → window: wparam 1 = a controller is connected.
pub const WM_STATUS: u32 = WM_APP + 1;
/// Network thread → window: the session is over, close.
pub const WM_ENDED: u32 = WM_APP + 2;

const ID_RESTART: usize = 101;
const ID_STOP: usize = 102;

pub enum UiEvent {
    Restart,
    Stop,
    Status(bool),
    Ended,
}

thread_local! {
    static HANDLER: RefCell<Option<Box<dyn FnMut(UiEvent)>>> = RefCell::new(None);
    static STATUS: RefCell<HWND> = RefCell::new(HWND::default());
}

fn dispatch(ev: UiEvent) {
    HANDLER.with(|h| {
        if let Ok(mut h) = h.try_borrow_mut() {
            if let Some(f) = h.as_mut() {
                f(ev);
            }
        }
    });
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => match wparam.0 & 0xFFFF {
            ID_RESTART => dispatch(UiEvent::Restart),
            ID_STOP => dispatch(UiEvent::Stop),
            _ => {}
        },
        WM_STATUS => dispatch(UiEvent::Status(wparam.0 == 1)),
        WM_ENDED => dispatch(UiEvent::Ended),
        WM_CLOSE => dispatch(UiEvent::Stop),
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
    LRESULT(0)
}

/// Creates the status window. `elevated` hides the restart button and marks the title.
pub fn create(status: &str, elevated: bool) -> Result<HWND> {
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("featherdesk.client");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as usize as *mut _),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut r = RECT { left: 0, top: 0, right: 360, bottom: 110 };
        let _ = AdjustWindowRect(&mut r, style, false);
        let title = if elevated { "featherdesk (administrator)" } else { "featherdesk" };
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST,
            class,
            &HSTRING::from(title),
            style | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            r.right - r.left,
            r.bottom - r.top,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .context("CreateWindowExW failed")?;
        let font = GetStockObject(DEFAULT_GUI_FONT);
        let child = |class: windows::core::PCWSTR, text: &str, style: WINDOW_STYLE, x, y, w, h, id: usize| {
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
        let label = child(w!("STATIC"), status, WINDOW_STYLE(0), 16, 16, 328, 36, 0)?;
        STATUS.with(|s| *s.borrow_mut() = label);
        if !elevated {
            child(w!("BUTTON"), "Restart as administrator", WINDOW_STYLE(BS_PUSHBUTTON as u32), 16, 64, 200, 30, ID_RESTART)?;
        }
        child(w!("BUTTON"), "Stop", WINDOW_STYLE(BS_PUSHBUTTON as u32), 264, 64, 80, 30, ID_STOP)?;
        Ok(hwnd)
    }
}

pub fn set_status(text: &str) {
    STATUS.with(|s| unsafe {
        let _ = SetWindowTextW(*s.borrow(), &HSTRING::from(text));
    });
}

/// Runs the message loop until the window is destroyed.
pub fn run(handler: impl FnMut(UiEvent) + 'static) {
    HANDLER.with(|h| *h.borrow_mut() = Some(Box::new(handler)));
    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    HANDLER.with(|h| *h.borrow_mut() = None);
}

pub fn destroy(hwnd: HWND) {
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

pub fn error_box(hwnd: HWND, text: &str) {
    unsafe {
        MessageBoxW(Some(hwnd), &HSTRING::from(text), w!("featherdesk"), MB_OK | MB_ICONWARNING);
    }
}

/// Posts to the window from another thread.
pub fn post(hwnd: SendHwnd, msg: u32, wparam: usize) {
    unsafe {
        let _ = PostMessageW(Some(hwnd.0), msg, WPARAM(wparam), LPARAM(0));
    }
}

/// An HWND that may be moved to another thread (only used with PostMessageW).
#[derive(Clone, Copy)]
pub struct SendHwnd(pub HWND);
unsafe impl Send for SendHwnd {}
