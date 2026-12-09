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
/// Call first thing in every binary. Errors (already set) are ignored.
pub fn set_dpi_aware() {
    use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}
