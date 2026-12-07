//! Shows NV12 frames in a window: flip-model swapchain, GPU color conversion,
//! letterboxed to keep the remote screen's aspect ratio.

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_DISCARD,
    DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIDevice, IDXGIFactory2, IDXGISwapChain1,
};
use windows::core::Interface;

use super::vp::VideoProcessor;
use super::{D3DDevice, GpuFrame};
use crate::{PlatformError, Size};

pub struct Renderer {
    dev: D3DDevice,
    swapchain: IDXGISwapChain1,
    target: Size,
    /// Video processor for (frame size, target size); rebuilt when either changes.
    vp: Option<(Size, Size, VideoProcessor)>,
}

impl Renderer {
    pub fn new(dev: &D3DDevice, hwnd: HWND, width: u32, height: u32) -> Result<Renderer, PlatformError> {
        let target = Size { width: width.max(1), height: height.max(1) };
        unsafe {
            let factory: IDXGIFactory2 = dev.device.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: target.width,
                Height: target.height,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                Flags: 0,
            };
            let swapchain = factory.CreateSwapChainForHwnd(&dev.device, hwnd, &desc, None, None)?;
            Ok(Renderer { dev: dev.clone(), swapchain, target, vp: None })
        }
    }

    /// Follows the window's client size. 0×0 (minimized) is ignored.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), PlatformError> {
        if width == 0 || height == 0 {
            return Ok(());
        }
        let size = Size { width, height };
        if size == self.target {
            return Ok(());
        }
        self.vp = None;
        unsafe {
            self.swapchain.ResizeBuffers(0, width, height, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
        }
        self.target = size;
        Ok(())
    }

    pub fn present(&mut self, frame: &GpuFrame) -> Result<(), PlatformError> {
        let rebuild = !matches!(&self.vp, Some((f, t, _)) if *f == frame.size && *t == self.target);
        if rebuild {
            let vp = VideoProcessor::new(
                &self.dev,
                frame.size,
                self.target,
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            )?;
            self.vp = Some((frame.size, self.target, vp));
        }
        let (_, _, vp) = self.vp.as_ref().expect("built above");
        unsafe {
            let back: ID3D11Texture2D = self.swapchain.GetBuffer(0)?;
            vp.blt(&frame.texture, &back, Some(letterbox(frame.size, self.target)))?;
            self.swapchain.Present(1, DXGI_PRESENT(0)).ok()?;
        }
        Ok(())
    }
}

/// The largest rectangle of `frame`'s aspect ratio centered in `target`.
pub fn letterbox(frame: Size, target: Size) -> RECT {
    let (fw, fh) = (frame.width.max(1) as u64, frame.height.max(1) as u64);
    let (tw, th) = (target.width as u64, target.height as u64);
    let (w, h) = if tw * fh > th * fw { (fw * th / fh, th) } else { (tw, fh * tw / fw) };
    let x = (tw - w) / 2;
    let y = (th - h) / 2;
    RECT { left: x as i32, top: y as i32, right: (x + w) as i32, bottom: (y + h) as i32 }
}
