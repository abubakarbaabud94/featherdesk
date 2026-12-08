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

#[cfg(test)]
mod tests {
    //! Bug found in the loopback run: the picture came out darker than the screen.
    //! White must stay white through capture (RGB→NV12) and display (NV12→RGB).
    use super::*;
    use crate::windows::{GpuFrame, read_nv12_luma_mean, solid_nv12};
    use windows::Win32::Graphics::Dxgi::Common::*;

    const S: Size = Size { width: 256, height: 128 };

    fn bgra_texture(dev: &D3DDevice, value: u8) -> ID3D11Texture2D {
        bgra_texture_alpha(dev, value, 255)
    }

    fn bgra_texture_alpha(dev: &D3DDevice, value: u8, alpha: u8) -> ID3D11Texture2D {
        let data: Vec<u8> = (0..S.width * S.height).flat_map(|_| [value, value, value, alpha]).collect();
        let desc = D3D11_TEXTURE2D_DESC {
            Width: S.width,
            Height: S.height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let init = D3D11_SUBRESOURCE_DATA { pSysMem: data.as_ptr() as *const _, SysMemPitch: S.width * 4, SysMemSlicePitch: 0 };
        let mut t = None;
        unsafe { dev.device.CreateTexture2D(&desc, Some(&init), Some(&mut t)).unwrap() };
        t.unwrap()
    }

    fn bgra_mean(dev: &D3DDevice, tex: &ID3D11Texture2D) -> f64 {
        unsafe {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: S.width,
                Height: S.height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut st = None;
            dev.device.CreateTexture2D(&desc, None, Some(&mut st)).unwrap();
            let st = st.unwrap();
            dev.context.CopyResource(&st, tex);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            dev.context.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut map)).unwrap();
            let mut sum = 0u64;
            for row in 0..S.height as usize {
                let line = std::slice::from_raw_parts((map.pData as *const u8).add(row * map.RowPitch as usize), S.width as usize * 4);
                // B, G, R of every pixel (skip alpha).
                sum += line.chunks(4).map(|p| p[0] as u64 + p[1] as u64 + p[2] as u64).sum::<u64>();
            }
            dev.context.Unmap(&st, 0);
            sum as f64 / (S.width * S.height * 3) as f64
        }
    }

    #[test]
    fn capture_conversion_keeps_white() {
        let dev = D3DDevice::new().unwrap();
        let vp = VideoProcessor::new(&dev, S, S, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709).unwrap();
        let out = texture(&dev, S, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET).unwrap();
        vp.blt(&bgra_texture(&dev, 255), &out, None).unwrap();
        let luma = read_nv12_luma_mean(&dev, &GpuFrame { texture: out, size: S }).unwrap();
        assert!((luma - 235.0).abs() <= 3.0, "white became luma {luma}, want 235 (studio range)");
    }

    #[test]
    fn display_conversion_keeps_white() {
        let dev = D3DDevice::new().unwrap();
        let vp = VideoProcessor::new(&dev, S, S, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709).unwrap();
        let out = texture(&dev, S, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_RENDER_TARGET).unwrap();
        let white = solid_nv12(&dev, S, 235, 128, 128).unwrap();
        vp.blt(&white.texture, &out, None).unwrap();
        let v = bgra_mean(&dev, &out);
        assert!(v >= 250.0, "studio white became {v}, want 255");
    }

    /// Desktop Duplication frames can carry alpha 0; it must not darken the picture.
    #[test]
    fn capture_ignores_desktop_alpha() {
        let dev = D3DDevice::new().unwrap();
        let vp = VideoProcessor::new(&dev, S, S, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709).unwrap();
        let out = texture(&dev, S, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET).unwrap();
        vp.blt(&bgra_texture_alpha(&dev, 255, 0), &out, None).unwrap();
        let luma = read_nv12_luma_mean(&dev, &GpuFrame { texture: out, size: S }).unwrap();
        assert!((luma - 235.0).abs() <= 3.0, "white with alpha 0 became luma {luma}, want 235");
    }
}
