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
        if !has_stderr {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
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
