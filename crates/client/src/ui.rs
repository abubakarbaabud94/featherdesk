//! The client's small window: the session code while waiting, the banner
//! "@login is viewing your screen" during a session, and its buttons.

use std::cell::RefCell;
use std::sync::Mutex;

use anyhow::{Context, Result};
use featherdesk_proto::{Profile, SessionCode};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, HBRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use crate::dpi;
use crate::text::{T, lang, tr, viewing};

/// Session thread → window: updates are queued; this message says "look".
pub const WM_UPDATE: u32 = WM_APP + 1;
/// Session thread → window: the session thread is over, close.
pub const WM_ENDED: u32 = WM_APP + 2;

/// The layout at 100 % scaling: the client area, then `[x, y, w, h]` of each control.
const CLIENT: (i32, i32) = (360, 130);
const CODE: [i32; 4] = [16, 8, 328, 38];
const STATUS: [i32; 4] = [16, 50, 328, 32];
const RESTART: [i32; 4] = [16, 88, 180, 30];
const REPORT: [i32; 4] = [204, 88, 64, 30];
const STOP: [i32; 4] = [276, 88, 68, 30];

const ID_RESTART: usize = 101;
const ID_STOP: usize = 102;
const ID_REPORT: usize = 103;

pub enum UiEvent {
    Restart,
    Stop,
    /// Report from the banner (during a session).
    Report,
    Update(Update),
    Ended,
}

/// What the session thread wants shown.
pub enum Update {
    Code(SessionCode),
    Status(String),
    Request(Profile),
    CloseRequest,
    Banner(String),
}

static QUEUE: Mutex<Vec<Update>> = Mutex::new(Vec::new());

thread_local! {
    static HANDLER: RefCell<Option<Box<dyn FnMut(UiEvent)>>> = RefCell::new(None);
    static PARTS: RefCell<Parts> = RefCell::new(Parts::default());
}

#[derive(Default)]
struct Parts {
    code: HWND,
    status: HWND,
    restart: Option<HWND>,
    report: HWND,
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
            ID_REPORT => dispatch(UiEvent::Report),
            _ => {}
        },
        WM_UPDATE => {
            let updates = std::mem::take(&mut *QUEUE.lock().unwrap());
            for u in updates {
                dispatch(UiEvent::Update(u));
            }
        }
        WM_ENDED => dispatch(UiEvent::Ended),
        WM_CLOSE => dispatch(UiEvent::Stop),
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
    LRESULT(0)
}

/// Creates the window. `elevated` hides the restart button and marks the title.
pub fn create(elevated: bool) -> Result<HWND> {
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
        let dpi = dpi::system();
        let (w, h) = dpi::window_size(CLIENT.0, CLIENT.1, style, WS_EX_TOPMOST, dpi);
        let title = if elevated { "featherdesk (administrator)" } else { "featherdesk" };
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST,
            class,
            &HSTRING::from(title),
            style | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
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
        let code = child(w!("STATIC"), "", WINDOW_STYLE(0x01 /* SS_CENTER */), CODE, 0)?;
        SendMessageW(code, WM_SETFONT, Some(WPARAM(dpi::big().0 as usize)), Some(LPARAM(1)));
        let status = child(w!("STATIC"), tr(lang(), T::Connecting), WINDOW_STYLE(0x01), STATUS, 0)?;
        let btn = WINDOW_STYLE(BS_PUSHBUTTON as u32);
        let restart = if elevated { None } else { Some(child(w!("BUTTON"), tr(lang(), T::RestartAdmin), btn, RESTART, ID_RESTART)?) };
        let report = child(w!("BUTTON"), tr(lang(), T::Report), btn, REPORT, ID_REPORT)?;
        let _ = ShowWindow(report, SW_HIDE);
        child(w!("BUTTON"), tr(lang(), T::Stop), btn, STOP, ID_STOP)?;
        PARTS.with(|p| *p.borrow_mut() = Parts { code, status, restart, report });
        Ok(hwnd)
    }
}

fn set_text(h: HWND, text: &str) {
    unsafe {
        let _ = SetWindowTextW(h, &HSTRING::from(text));
    }
}

/// Waiting for a helper: the code, big.
pub fn show_code(code: &SessionCode) {
    PARTS.with(|p| {
        let p = p.borrow();
        set_text(p.code, &code.to_string());
        set_text(p.status, tr(lang(), T::TellCode));
        unsafe {
            let _ = ShowWindow(p.report, SW_HIDE);
        }
    });
}

/// During a session.
pub fn show_banner(login: &str) {
    PARTS.with(|p| {
        let p = p.borrow();
        set_text(p.code, "");
        set_text(p.status, &viewing(lang(), login));
        unsafe {
            let _ = ShowWindow(p.report, SW_SHOW);
        }
    });
}

/// Anything else (connecting, server unreachable…); the code is hidden.
pub fn show_status(text: &str) {
    PARTS.with(|p| {
        let p = p.borrow();
        set_text(p.code, "");
        set_text(p.status, text);
        unsafe {
            let _ = ShowWindow(p.report, SW_HIDE);
        }
    });
}

/// Hides "Restart as administrator" once it has been used.
pub fn hide_restart() {
    PARTS.with(|p| {
        if let Some(r) = p.borrow().restart {
            unsafe {
                let _ = ShowWindow(r, SW_HIDE);
            }
        }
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

/// The session thread's way to update the window.
#[derive(Clone, Copy)]
pub struct UiHandle(pub SendHwnd);

impl UiHandle {
    pub fn update(&self, u: Update) {
        QUEUE.lock().unwrap().push(u);
        post(self.0, WM_UPDATE, 0);
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    use crate::dpi::{fits_button, fits_lines, SCALES};
    use crate::text::{Lang, waiting_for};

    #[test]
    fn texts_fit_at_every_scale() {
        for dpi in SCALES {
            for lang in [Lang::En, Lang::Id] {
                for t in [T::Connecting, T::TellCode, T::Restarting, T::Retrying] {
                    assert!(fits_lines(tr(lang, t), STATUS[2], 2, dpi), "{t:?} {lang:?} at {dpi} dpi");
                }
                let login = "a-rather-long-login";
                assert!(fits_lines(&waiting_for(lang, login), STATUS[2], 2, dpi), "waiting {lang:?} at {dpi}");
                assert!(fits_lines(&viewing(lang, login), STATUS[2], 2, dpi), "viewing {lang:?} at {dpi}");
                assert!(fits_button(tr(lang, T::RestartAdmin), RESTART[2], dpi), "restart {lang:?} at {dpi}");
                assert!(fits_button(tr(lang, T::Report), REPORT[2], dpi), "report {lang:?} at {dpi}");
                assert!(fits_button(tr(lang, T::Stop), STOP[2], dpi), "stop {lang:?} at {dpi}");
            }
        }
    }
}
