//! GPU color conversion + scaling with the D3D11 video processor
//! (BGRA → NV12 for capture, NV12 → BGRA for display).

use std::mem::ManuallyDrop;

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_COLOR_SPACE_TYPE, DXGI_RATIONAL};
use windows::core::Interface;

use super::D3DDevice;
use crate::{PlatformError, Size};

pub(crate) struct VideoProcessor {
    vdev: ID3D11VideoDevice,
    vctx: ID3D11VideoContext1,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
}

impl VideoProcessor {
    pub(crate) fn new(
        dev: &D3DDevice,
        input: Size,
        output: Size,
        in_cs: DXGI_COLOR_SPACE_TYPE,
        out_cs: DXGI_COLOR_SPACE_TYPE,
    ) -> Result<VideoProcessor, PlatformError> {
        unsafe {
            let vdev: ID3D11VideoDevice = dev.device.cast()?;
            let vctx: ID3D11VideoContext1 = dev.context.cast()?;
            let rate = DXGI_RATIONAL { Numerator: 30, Denominator: 1 };
            let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: rate,
                InputWidth: input.width,
                InputHeight: input.height,
                OutputFrameRate: rate,
                OutputWidth: output.width,
                OutputHeight: output.height,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            };
            let enumerator = vdev.CreateVideoProcessorEnumerator(&desc)?;
            let processor = vdev.CreateVideoProcessor(&enumerator, 0)?;
            vctx.VideoProcessorSetStreamColorSpace1(&processor, 0, in_cs);
            vctx.VideoProcessorSetOutputColorSpace1(&processor, out_cs);
            // No automatic processing (denoise, edge enhancement...): it costs GPU time.
            vctx.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            // Letterbox bars are black (YCbCr=false: the color is given as RGBA).
            let black = D3D11_VIDEO_COLOR { Anonymous: D3D11_VIDEO_COLOR_0 { RGBA: D3D11_VIDEO_COLOR_RGBA { R: 0.0, G: 0.0, B: 0.0, A: 1.0 } } };
            vctx.VideoProcessorSetOutputBackgroundColor(&processor, false, &black);
            Ok(VideoProcessor { vdev, vctx, enumerator, processor })
        }
    }

    /// Turns the input clockwise before scaling (for rotated monitors).
    pub(crate) fn set_rotation(&self, rotation: crate::Rotation) {
        let r = match rotation {
            crate::Rotation::None => D3D11_VIDEO_PROCESSOR_ROTATION_IDENTITY,
            crate::Rotation::Cw90 => D3D11_VIDEO_PROCESSOR_ROTATION_90,
            crate::Rotation::Cw180 => D3D11_VIDEO_PROCESSOR_ROTATION_180,
            crate::Rotation::Cw270 => D3D11_VIDEO_PROCESSOR_ROTATION_270,
        };
        unsafe {
            self.vctx.VideoProcessorSetStreamRotation(&self.processor, 0, r != D3D11_VIDEO_PROCESSOR_ROTATION_IDENTITY, r);
        }
    }

    /// Draws all of `input` into `dest` (a rectangle of `output`; whole output if None).
    /// Pixels of `output` outside `dest` are filled with the background (black).
    pub(crate) fn blt(
        &self,
        input: &ID3D11Texture2D,
        output: &ID3D11Texture2D,
        dest: Option<RECT>,
    ) -> Result<(), PlatformError> {
        unsafe {
            let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 },
                },
            };
            let mut in_view = None;
            self.vdev.CreateVideoProcessorInputView(input, &self.enumerator, &in_desc, Some(&mut in_view))?;
            let out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
            };
            let mut out_view = None;
            self.vdev.CreateVideoProcessorOutputView(output, &self.enumerator, &out_desc, Some(&mut out_view))?;
            let out_view = out_view.ok_or_else(|| PlatformError::Os("no output view".into()))?;

            match dest {
                Some(r) => {
                    self.vctx.VideoProcessorSetStreamDestRect(&self.processor, 0, true, Some(&r));
                    self.vctx.VideoProcessorSetOutputTargetRect(&self.processor, false, None);
                }
                None => {
                    self.vctx.VideoProcessorSetStreamDestRect(&self.processor, 0, false, None);
                    self.vctx.VideoProcessorSetOutputTargetRect(&self.processor, false, None);
                }
            }
            let stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(in_view),
                ..Default::default()
            };
            let streams = [stream];
            let res = self.vctx.VideoProcessorBlt(&self.processor, &out_view, 0, &streams);
            let [mut s] = streams;
            ManuallyDrop::drop(&mut s.pInputSurface);
            res?;
            Ok(())
        }
    }
}

/// Creates a 2D texture usable as video processor input/output and encoder input.
pub(crate) fn texture(
    dev: &D3DDevice,
    size: Size,
    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    bind: D3D11_BIND_FLAG,
) -> Result<ID3D11Texture2D, PlatformError> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: size.width,
        Height: size.height,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut tex = None;
    unsafe { dev.device.CreateTexture2D(&desc, None, Some(&mut tex))? };
    tex.ok_or_else(|| PlatformError::Os("CreateTexture2D returned nothing".into()))
}
