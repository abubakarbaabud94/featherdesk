//! The start window: GitHub sign-in, then the session code and Connect.

use std::cell::RefCell;
use std::sync::Mutex;

use anyhow::{Context, Result};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    COLOR_WINDOW, CreateFontW, DEFAULT_GUI_FONT, FONT_CHARSET, FONT_CLIP_PRECISION,
    FONT_OUTPUT_PRECISION, FONT_QUALITY, GetStockObject, HBRUSH, HFONT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use crate::login::LoginUi;
use crate::window::{SendHwnd, post};

/// Network thread → window: updates are queued; this message says "look".
pub const WM_UPDATE: u32 = WM_APP + 1;
/// Network thread → window: connected, hand over to the viewer.
pub const WM_READY: u32 = WM_APP + 2;
/// Network thread → window: it ended with an error (queued as `Failed`).
pub const WM_FAILED: u32 = WM_APP + 3;

const ID_CONNECT: usize = 301;
const ID_LOGOUT: usize = 302;
const ID_OPEN: usize = 303;
const ID_CODE: usize = 304;
/// Enter in the code box (IsDialogMessage sends IDOK).
const IDOK: usize = 1;

pub enum StartEvent {
    Connect(String),
    Logout,
    /// "Open github.com/login/device".
    Open,
    Update(StartUpdate),
    Ready,
    Failed,
    Close,
}

/// What the network thread wants shown.
pub enum StartUpdate {
    SignedIn(String),
    LoginCode {
        user_code: String,
        verification_uri: String,
    },
    /// `busy`: a request is under way; Connect and Log out are disabled.
    Status {
        text: String,
        busy: bool,
    },
    Failed(String),
}

static QUEUE: Mutex<Vec<StartUpdate>> = Mutex::new(Vec::new());

thread_local! {
    static HANDLER: RefCell<Option<Box<dyn FnMut(StartEvent)>>> = RefCell::new(None);
    static PARTS: RefCell<Parts> = RefCell::new(Parts::default());
}

#[derive(Default)]
struct Parts {
    hwnd: HWND,
    header: HWND,
    login_code: HWND,
    open: HWND,
    code: HWND,
    connect: HWND,
    status: HWND,
    logout: HWND,
    /// Where GitHub's device code is entered (from the server).
    verification_uri: String,
}

fn dispatch(ev: StartEvent) {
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
            ID_CONNECT | IDOK => dispatch(StartEvent::Connect(code_text())),
            ID_LOGOUT => dispatch(StartEvent::Logout),
            ID_OPEN => dispatch(StartEvent::Open),
            _ => {}
        },
        WM_UPDATE => {
            let updates = std::mem::take(&mut *QUEUE.lock().unwrap());
            for u in updates {
                dispatch(StartEvent::Update(u));
            }
        }
        WM_READY => dispatch(StartEvent::Ready),
        WM_FAILED => dispatch(StartEvent::Failed),
        WM_CLOSE => dispatch(StartEvent::Close),
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
    LRESULT(0)
}

fn big_font() -> HFONT {
    unsafe {
        CreateFontW(
            30,
            0,
            0,
            0,
            700,
            0,
            0,
            0,
            FONT_CHARSET(0),
            FONT_OUTPUT_PRECISION(0),
            FONT_CLIP_PRECISION(0),
            FONT_QUALITY(5), // ClearType
            0,
            w!("Segoe UI"),
        )
    }
}

pub fn create() -> Result<HWND> {
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("featherdesk.start");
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
        let mut r = RECT {
            left: 0,
            top: 0,
            right: 360,
            bottom: 184,
        };
        let _ = AdjustWindowRect(&mut r, style, false);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            w!("featherdesk"),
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
        featherdesk_platform::windows::set_app_icon(hwnd);
        let font = GetStockObject(DEFAULT_GUI_FONT);
        let child = |ex: WINDOW_EX_STYLE,
                     class: PCWSTR,
                     text: &str,
                     style: WINDOW_STYLE,
                     x,
                     y,
                     w,
                     h,
                     id: usize,
                     visible: bool| {
            let vis = if visible { WS_VISIBLE } else { WINDOW_STYLE(0) };
            let c = CreateWindowExW(
                ex,
                class,
                &HSTRING::from(text),
                style | WS_CHILD | vis,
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
                SendMessageW(
                    c,
                    WM_SETFONT,
                    Some(WPARAM(font.0 as usize)),
                    Some(LPARAM(1)),
                );
            }
            c
        };
        let none = WINDOW_EX_STYLE(0);
        let btn = WINDOW_STYLE(BS_PUSHBUTTON as u32) | WS_TABSTOP;
        let header = child(
            none,
            w!("STATIC"),
            "Signing in…",
            WINDOW_STYLE(0),
            16,
            12,
            328,
            20,
            0,
            true,
        )?;
        let login_code = child(
            none,
            w!("STATIC"),
            "",
            WINDOW_STYLE(0x01 /* SS_CENTER */),
            16,
            34,
            328,
            36,
            0,
            false,
        )?;
        SendMessageW(
            login_code,
            WM_SETFONT,
            Some(WPARAM(big_font().0 as usize)),
            Some(LPARAM(1)),
        );
        let open = child(
            none,
            w!("BUTTON"),
            "Open github.com/login/device",
            btn,
            16,
            74,
            328,
            28,
            ID_OPEN,
            false,
        )?;
        let code = child(
            WS_EX_CLIENTEDGE,
            w!("EDIT"),
            "",
            WINDOW_STYLE(0x80 /* ES_AUTOHSCROLL */) | WS_TABSTOP,
            16,
            40,
            220,
            26,
            ID_CODE,
            false,
        )?;
        let connect = child(
            none,
            w!("BUTTON"),
            "Connect",
            WINDOW_STYLE(BS_DEFPUSHBUTTON as u32) | WS_TABSTOP,
            244,
            39,
            100,
            28,
            ID_CONNECT,
            false,
        )?;
        let status = child(
            none,
            w!("STATIC"),
            "",
            WINDOW_STYLE(0),
            16,
            110,
            328,
            34,
            0,
            true,
        )?;
        let logout = child(
            none,
            w!("BUTTON"),
            "Log out",
            btn,
            264,
            148,
            80,
            26,
            ID_LOGOUT,
            false,
        )?;
        PARTS.with(|p| {
            *p.borrow_mut() = Parts {
                hwnd,
                header,
                login_code,
                open,
                code,
                connect,
                status,
                logout,
                verification_uri: String::new(),
            }
        });
        Ok(hwnd)
    }
}

fn set_text(h: HWND, text: &str) {
    unsafe {
        let _ = SetWindowTextW(h, &HSTRING::from(text));
    }
}

fn show(h: HWND, on: bool) {
    unsafe {
        let _ = ShowWindow(h, if on { SW_SHOW } else { SW_HIDE });
    }
}

fn enable(h: HWND, on: bool) {
    unsafe {
        let _ = EnableWindow(h, on);
    }
}

fn code_text() -> String {
    PARTS.with(|p| {
        let h = p.borrow().code;
        let mut buf = [0u16; 64];
        let n = unsafe { GetWindowTextW(h, &mut buf) }.max(0) as usize;
        String::from_utf16_lossy(&buf[..n])
    })
}

/// Shows what the network thread sent.
pub fn apply(u: StartUpdate) {
    PARTS.with(|p| {
        let mut p = p.borrow_mut();
        match u {
            StartUpdate::LoginCode {
                user_code,
                verification_uri,
            } => {
                set_text(
                    p.header,
                    "Sign in with GitHub: enter this code at github.com/login/device",
                );
                set_text(p.login_code, &user_code);
                set_text(p.status, "Waiting for you to sign in on GitHub…");
                for h in [p.login_code, p.open] {
                    show(h, true);
                }
                for h in [p.code, p.connect, p.logout] {
                    show(h, false);
                }
                p.verification_uri = verification_uri;
            }
            StartUpdate::SignedIn(login) => {
                set_text(
                    p.header,
                    &format!("Signed in as @{login}. Enter the code they read to you:"),
                );
                set_text(p.status, "");
                for h in [p.login_code, p.open] {
                    show(h, false);
                }
                for h in [p.code, p.connect, p.logout] {
                    show(h, true);
                    enable(h, true);
                }
                unsafe {
                    let _ = SetFocus(Some(p.code));
                }
            }
            StartUpdate::Status { text, busy } => {
                set_text(p.status, &text);
                for h in [p.code, p.connect, p.logout] {
                    enable(h, !busy);
                }
            }
            StartUpdate::Failed(text) => set_text(p.status, &text),
        }
    });
}

/// Shows a status line from the window thread itself.
pub fn status(text: &str, busy: bool) {
    apply(StartUpdate::Status {
        text: text.into(),
        busy,
    });
}

/// Opens GitHub's device page in the browser (only a github.com page).
pub fn open_verification_page() {
    let uri = PARTS.with(|p| p.borrow().verification_uri.clone());
    if !uri.starts_with("https://github.com/") {
        log::warn!("not opening {uri:?}: not a github.com page");
        return;
    }
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(uri.as_str()),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}

/// Runs the message loop until the window is destroyed. Tab and Enter work
/// as in a dialog.
pub fn run(handler: impl FnMut(StartEvent) + 'static) {
    HANDLER.with(|h| *h.borrow_mut() = Some(Box::new(handler)));
    let hwnd = PARTS.with(|p| p.borrow().hwnd);
    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if IsDialogMessageW(hwnd, &msg).as_bool() {
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    HANDLER.with(|h| *h.borrow_mut() = None);
}

/// The network thread's way to update the start window.
#[derive(Clone, Copy)]
pub struct StartHandle(pub SendHwnd);

impl StartHandle {
    pub fn update(&self, u: StartUpdate) {
        QUEUE.lock().unwrap().push(u);
        post(self.0, WM_UPDATE);
    }

    pub fn status(&self, text: &str, busy: bool) {
        log::info!("{text}");
        self.update(StartUpdate::Status {
            text: text.into(),
            busy,
        });
    }

    pub fn ready(&self) {
        post(self.0, WM_READY);
    }

    /// The network thread failed; the window shows `text` and closes.
    pub fn failed(&self, text: String) {
        log::warn!("{text}");
        QUEUE.lock().unwrap().push(StartUpdate::Failed(text));
        post(self.0, WM_UPDATE);
        post(self.0, WM_FAILED);
    }
}

impl LoginUi for StartHandle {
    fn login_code(&self, user_code: &str, verification_uri: &str) {
        log::info!("GitHub login code: {user_code}");
        self.update(StartUpdate::LoginCode {
            user_code: user_code.into(),
            verification_uri: verification_uri.into(),
        });
    }
}
