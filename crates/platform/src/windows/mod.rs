//! Windows implementations: D3D11, DXGI Desktop Duplication, Media Foundation.

mod capture;
mod decoder;
mod encoder;
mod mf;
mod render;
mod device;
mod input;
mod integrity;
mod vp;

pub use capture::{DxgiCapturer, MonitorDesc, list_monitors};
pub use decoder::{MfDecoder, read_nv12_luma_mean};
pub use encoder::{EncoderKind, MfEncoder, solid_nv12};
pub use device::{D3DDevice, GpuFrame};
pub use crate::Injected;
pub use input::{INJECTED_MARK, Injector};
pub use render::{Renderer, letterbox};

use crate::PlatformError;

impl From<windows::core::Error> for PlatformError {
    fn from(e: windows::core::Error) -> Self {
        PlatformError::Os(format!("{} ({:#010x})", e.message(), e.code().0))
    }
}

/// Makes the process per-monitor DPI aware so sizes are true pixels.
/// Release builds have no console window. Started from a terminal, they
/// write to it anyway; when stderr was redirected (the scripts), it stays so.
/// Call first thing in every binary.
pub fn attach_parent_console() {
    use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE};
    unsafe {
        let has_stderr = GetStdHandle(STD_ERROR_HANDLE).is_ok_and(|h| !h.is_invalid() && !h.0.is_null());
        let attached = !has_stderr && AttachConsole(ATTACH_PARENT_PROCESS).is_ok();
        NO_CONSOLE.store(needs_box(has_stderr, attached), std::sync::atomic::Ordering::Relaxed);
    }
}

/// Set by `attach_parent_console`: nobody would read a start-up error on stderr.
static NO_CONSOLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A start-up error needs a message box only when it cannot be printed:
/// no redirected stderr and no terminal to attach to (double-clicked).
fn needs_box(has_stderr: bool, attached: bool) -> bool {
    !has_stderr && !attached
}

/// For errors at start-up: printed to stderr, and shown in a message box
/// when there is no console to read it (a script never waits on a box).
pub fn startup_error(app: &str, text: &str) {
    eprintln!("{app}: {text}");
    if NO_CONSOLE.load(std::sync::atomic::Ordering::Relaxed) {
        error_box(text);
    }
}

/// A warning message box with no owner window, for errors at start-up.
pub fn error_box(text: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONWARNING, MB_OK, MessageBoxW};
    use windows::core::{HSTRING, w};
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), w!("featherdesk"), MB_OK | MB_ICONWARNING);
    }
}

/// Call first thing in every binary. Errors (already set) are ignored.
pub fn set_dpi_aware() {
    use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

#[cfg(test)]
mod console_tests {
    #[test]
    fn box_only_without_a_console() {
        assert!(super::needs_box(false, false)); // double-clicked
        assert!(!super::needs_box(true, false)); // stderr redirected (scripts)
        assert!(!super::needs_box(false, true)); // started from a terminal
    }
}
