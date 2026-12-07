use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice,
    ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
};
use windows::core::Interface;

use crate::{PlatformError, Size};

/// A hardware D3D11 device shared by capture, codecs and rendering.
/// Multithread-protected because Media Foundation uses it from its own threads.
#[derive(Clone)]
pub struct D3DDevice {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
}

impl D3DDevice {
    pub fn new() -> Result<D3DDevice, PlatformError> {
        let mut device = None;
        let mut context = None;
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
        }
        let device: ID3D11Device = device.ok_or_else(|| PlatformError::Os("no D3D11 device".into()))?;
        let context: ID3D11DeviceContext = context.ok_or_else(|| PlatformError::Os("no D3D11 context".into()))?;
        unsafe {
            let mt: ID3D11Multithread = context.cast()?;
            let _ = mt.SetMultithreadProtected(true);
        }
        Ok(D3DDevice { device, context })
    }
}

/// An NV12 GPU texture at encode size.
#[derive(Clone)]
pub struct GpuFrame {
    pub texture: ID3D11Texture2D,
    pub size: Size,
}
