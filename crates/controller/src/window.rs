//! The controller's plain Win32 window and its message loop.

use std::cell::RefCell;

use anyhow::{Context, Result};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use featherdesk_platform::windows::INJECTED_MARK;
use featherdesk_proto::{InputEvent, MouseButton};
use windows::Win32::Graphics::Gdi::ValidateRect;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, w};

/// Posted by the network thread when frames are waiting.
pub const WM_FRAMES: u32 = WM_APP + 1;
/// Posted by the network thread when the session ended.
pub const WM_ENDED: u32 = WM_APP + 2;
/// Posted by the keyboard hook: wparam = packed key (see `hook::pack`).
pub const WM_HOOKKEY: u32 = WM_APP + 3;
/// Posted by the network thread when the client reports blocked input.
pub const WM_BLOCKED: u32 = WM_APP + 4;
/// System menu item: send Win key and Alt+Tab to the remote side.
pub const IDM_PASSTHROUGH: u32 = 0x0010;
/// Timer that clears the "input blocked" title.
pub const TIMER_TITLE: usize = 1;

/// What the window forwards to the app.
pub enum Event {
    Frames,
    Ended,
    Resized(u32, u32),
    Paint,
    CloseRequested,
    /// Pointer moved to (x, y) in client pixels; `captured` while a button is held.
    MouseMove { x: i32, y: i32, captured: bool },
    MouseButton { button: MouseButton, down: bool, x: i32, y: i32 },
    /// A key or wheel event that needs no window geometry.
    Input(InputEvent),
    FocusLost,
    TogglePassthrough,
    InputBlocked,
    Timer(usize),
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

fn point(lparam: LPARAM) -> (i32, i32) {
    ((lparam.0 & 0xFFFF) as i16 as i32, ((lparam.0 >> 16) & 0xFFFF) as i16 as i32)
}

fn button(hwnd: HWND, button: MouseButton, down: bool, lparam: LPARAM) {
    unsafe {
        if down {
            SetCapture(hwnd);
        }
    }
    let (x, y) = point(lparam);
    dispatch(Event::MouseButton { button, down, x, y });
    unsafe {
        let held = [VK_LBUTTON_STATE, VK_RBUTTON_STATE, VK_MBUTTON_STATE, VK_XBUTTON1_STATE, VK_XBUTTON2_STATE]
            .iter()
            .any(|&vk| (windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(vk) as u16 & 0x8000) != 0);
        if !down && !held {
            let _ = ReleaseCapture();
        }
    }
}

const VK_LBUTTON_STATE: i32 = 0x01;
const VK_RBUTTON_STATE: i32 = 0x02;
const VK_MBUTTON_STATE: i32 = 0x04;
const VK_XBUTTON1_STATE: i32 = 0x05;
const VK_XBUTTON2_STATE: i32 = 0x06;

/// True for input this machine's own featherdesk client injected (loopback).
fn injected_here() -> bool {
    unsafe { GetMessageExtraInfo().0 as usize == INJECTED_MARK }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let is_input = (WM_MOUSEFIRST..=WM_MOUSELAST).contains(&msg) || (WM_KEYFIRST..=WM_KEYLAST).contains(&msg);
    if is_input && injected_here() {
        return LRESULT(0);
    }
    let hiword = ((wparam.0 >> 16) & 0xFFFF) as u16;
    match msg {
        WM_MOUSEMOVE => {
            let (x, y) = point(lparam);
            let captured = unsafe { GetCapture() } == hwnd;
            dispatch(Event::MouseMove { x, y, captured });
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => button(hwnd, MouseButton::Left, true, lparam),
        WM_LBUTTONUP => button(hwnd, MouseButton::Left, false, lparam),
        WM_RBUTTONDOWN | WM_RBUTTONDBLCLK => button(hwnd, MouseButton::Right, true, lparam),
        WM_RBUTTONUP => button(hwnd, MouseButton::Right, false, lparam),
        WM_MBUTTONDOWN | WM_MBUTTONDBLCLK => button(hwnd, MouseButton::Middle, true, lparam),
        WM_MBUTTONUP => button(hwnd, MouseButton::Middle, false, lparam),
        WM_XBUTTONDOWN | WM_XBUTTONDBLCLK | WM_XBUTTONUP => {
            let b = if hiword == 2 { MouseButton::X2 } else { MouseButton::X1 };
            button(hwnd, b, msg != WM_XBUTTONUP, lparam);
            return LRESULT(1);
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            dispatch(Event::Input(InputEvent::Wheel { delta: hiword as i16, horizontal: msg == WM_MOUSEHWHEEL }))
        }
        // Alt and F10 go to the remote side, not to this window's menu.
        WM_KEYDOWN | WM_SYSKEYDOWN => dispatch(Event::Input(crate::input::key_event(lparam.0, true))),
        WM_KEYUP | WM_SYSKEYUP => dispatch(Event::Input(crate::input::key_event(lparam.0, false))),
        WM_CHAR | WM_SYSCHAR | WM_DEADCHAR | WM_SYSDEADCHAR => {}
        WM_HOOKKEY => dispatch(Event::Input(crate::hook::unpack(wparam.0))),
        WM_KILLFOCUS => dispatch(Event::FocusLost),
        WM_BLOCKED => dispatch(Event::InputBlocked),
        WM_TIMER => dispatch(Event::Timer(wparam.0)),
        WM_SYSCOMMAND if (wparam.0 as u32 & 0xFFF0) == IDM_PASSTHROUGH => dispatch(Event::TogglePassthrough),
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
        let menu = GetSystemMenu(hwnd, false);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING | MF_UNCHECKED, IDM_PASSTHROUGH as usize, w!("Send Win key and Alt+Tab"));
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

/// Ticks the passthrough item in the system menu.
pub fn set_passthrough_checked(hwnd: HWND, on: bool) {
    unsafe {
        let menu = GetSystemMenu(hwnd, false);
        let flag = if on { MF_CHECKED } else { MF_UNCHECKED };
        CheckMenuItem(menu, IDM_PASSTHROUGH, (MF_BYCOMMAND | flag).0);
    }
}

pub fn set_title(hwnd: HWND, title: &str) {
    unsafe {
        let _ = SetWindowTextW(hwnd, &HSTRING::from(title));
    }
}

/// (Re)starts a one-shot-ish timer: the handler kills it when it fires.
pub fn start_timer(hwnd: HWND, id: usize, ms: u32) {
    unsafe {
        SetTimer(Some(hwnd), id, ms, None);
    }
}

pub fn stop_timer(hwnd: HWND, id: usize) {
    unsafe {
        let _ = KillTimer(Some(hwnd), id);
    }
}

pub fn info_box(hwnd: HWND, text: &str) {
    unsafe {
        MessageBoxW(Some(hwnd), &HSTRING::from(text), w!("featherdesk"), MB_OK | MB_ICONINFORMATION);
    }
}

pub fn error_box(hwnd: HWND, text: &str) {
    unsafe {
        MessageBoxW(Some(hwnd), &HSTRING::from(text), w!("featherdesk"), MB_OK | MB_ICONWARNING);
    }
}

/// Posts a message to the window from another thread.
pub fn post(hwnd: SendHwnd, msg: u32) {
    post_with(hwnd, msg, 0);
}

pub fn post_with(hwnd: SendHwnd, msg: u32, wparam: usize) {
    unsafe {
        let _ = PostMessageW(Some(hwnd.0), msg, WPARAM(wparam), LPARAM(0));
    }
}

/// An HWND that may be moved to another thread (only used with PostMessageW).
#[derive(Clone, Copy)]
pub struct SendHwnd(pub HWND);
unsafe impl Send for SendHwnd {}
