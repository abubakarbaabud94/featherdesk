//! The controller's plain Win32 window and its message loop.

use std::cell::RefCell;

use anyhow::{Context, Result};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ValidateRect;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, w};

/// Posted by the network thread when frames are waiting.
pub const WM_FRAMES: u32 = WM_APP + 1;
/// Posted by the network thread when the session ended.
pub const WM_ENDED: u32 = WM_APP + 2;

/// What the window forwards to the app.
pub enum Event {
    Frames,
    Ended,
    Resized(u32, u32),
    Paint,
    CloseRequested,
}

thread_local! {
    static HANDLER: RefCell<Option<Box<dyn FnMut(Event)>>> = RefCell::new(None);
}

fn dispatch(ev: Event) {
    HANDLER.with(|h| {
        // Re-entrancy (e.g. a message box pumping messages) skips the event.
        if let Ok(mut h) = h.try_borrow_mut() {
            if let Some(f) = h.as_mut() {
                f(ev);
            }
        }
    });
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_FRAMES => dispatch(Event::Frames),
        WM_ENDED => dispatch(Event::Ended),
        WM_SIZE => dispatch(Event::Resized((lparam.0 & 0xFFFF) as u32, ((lparam.0 >> 16) & 0xFFFF) as u32)),
        WM_PAINT => {
            dispatch(Event::Paint);
            unsafe {
                let _ = ValidateRect(Some(hwnd), None);
            }
        }
        WM_CLOSE => dispatch(Event::CloseRequested),
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
    LRESULT(0)
}

/// Creates the main window with a client area of `width`×`height`.
pub fn create(title: &str, width: i32, height: i32) -> Result<HWND> {
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("featherdesk.controller");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let style = WS_OVERLAPPEDWINDOW;
        let mut r = RECT { left: 0, top: 0, right: width, bottom: height };
        let _ = AdjustWindowRect(&mut r, style, false);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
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
        Ok(hwnd)
    }
}

pub fn client_size(hwnd: HWND) -> (u32, u32) {
    let mut r = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut r);
    }
    ((r.right - r.left).max(0) as u32, (r.bottom - r.top).max(0) as u32)
}

/// Runs the message loop, sending window events to `handler`, until the window is destroyed.
pub fn run(handler: impl FnMut(Event) + 'static) {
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

/// Posts a message to the window from another thread.
pub fn post(hwnd: SendHwnd, msg: u32) {
    unsafe {
        let _ = PostMessageW(Some(hwnd.0), msg, WPARAM(0), LPARAM(0));
    }
}

/// An HWND that may be moved to another thread (only used with PostMessageW).
#[derive(Clone, Copy)]
pub struct SendHwnd(pub HWND);
unsafe impl Send for SendHwnd {}
