//! H.264 decoding with Media Foundation (DXVA when available), output as NV12 GPU frames.

use std::mem::ManuallyDrop;

use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Media::MediaFoundation::*;
use windows::core::Interface;

use super::mf;
use super::vp::texture;
use super::{D3DDevice, GpuFrame};
use crate::{Decoder, PlatformError, Size};

/// Decoded frames rotate through this many textures, so the renderer can still
/// be showing one while the next is written.
const RING: usize = 2;

pub struct MfDecoder {
    dev: D3DDevice,
    activate: IMFActivate,
    transform: IMFTransform,
    _manager: Option<IMFDXGIDeviceManager>,
    /// Coded frame size (aligned, e.g. 1280x736) and display size (cropped).
    coded: Size,
    display: Size,
    stride: u32,
    ring: Vec<ID3D11Texture2D>,
    next: usize,
}

impl MfDecoder {
    pub fn new(dev: &D3DDevice) -> Result<MfDecoder, PlatformError> {
        mf::startup()?;
        let flags = MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER;
        for a in mf::enum_mfts(MFT_CATEGORY_VIDEO_DECODER, flags, Some(MFVideoFormat_H264), Some(MFVideoFormat_NV12))? {
            match Self::setup(dev, a) {
                Ok(d) => return Ok(d),
                Err(e) => log::warn!("H.264 decoder rejected: {e}"),
            }
        }
        Err(PlatformError::NoDecoder)
    }

    fn setup(dev: &D3DDevice, activate: IMFActivate) -> Result<MfDecoder, PlatformError> {
        unsafe {
            let transform: IMFTransform = activate.ActivateObject()?;
            let mut manager = None;
            if let Ok(attrs) = transform.GetAttributes() {
                if attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 0 {
                    return Err(PlatformError::Os("async decoders are not used".into()));
                }
                let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
                if attrs.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) != 0 {
                    let m = mf::device_manager(dev)?;
                    transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, m.as_raw() as usize)?;
                    manager = Some(m);
                }
            }
            let inp = MFCreateMediaType()?;
            inp.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            inp.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            inp.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            transform.SetInputType(0, &inp, 0)?;
            let mut d = MfDecoder {
                dev: dev.clone(),
                activate,
                transform,
                _manager: manager,
                coded: Size { width: 0, height: 0 },
                display: Size { width: 0, height: 0 },
                stride: 0,
                ring: Vec::new(),
                next: 0,
            };
            d.pick_output_type()?;
            d.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            d.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(d)
        }
    }

    /// Selects NV12 output and reads the frame and display sizes from it.
    fn pick_output_type(&mut self) -> Result<(), PlatformError> {
        unsafe {
            let mut i = 0;
            loop {
                let t = self.transform.GetOutputAvailableType(0, i)?;
                if t.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_NV12 {
                    self.transform.SetOutputType(0, &t, 0)?;
                    if let Ok(fs) = t.GetUINT64(&MF_MT_FRAME_SIZE) {
                        self.coded = Size { width: (fs >> 32) as u32, height: fs as u32 };
                        self.display = display_size(&t).unwrap_or(self.coded);
                        self.stride = t.GetUINT32(&MF_MT_DEFAULT_STRIDE).unwrap_or(self.coded.width);
                        self.ring.clear();
                    }
                    return Ok(());
                }
                i += 1;
            }
        }
    }

    fn out_texture(&mut self) -> Result<ID3D11Texture2D, PlatformError> {
        if self.ring.is_empty() {
            for _ in 0..RING {
                self.ring.push(texture(
                    &self.dev,
                    self.display,
                    DXGI_FORMAT_NV12,
                    D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE,
                )?);
            }
        }
        let t = self.ring[self.next].clone();
        self.next = (self.next + 1) % RING;
        Ok(t)
    }

    /// Copies a decoded sample (GPU or system memory) into our own NV12 texture.
    fn to_frame(&mut self, sample: &IMFSample) -> Result<GpuFrame, PlatformError> {
        let out = self.out_texture()?;
        let size = self.display;
        unsafe {
            let buffer = sample.GetBufferByIndex(0)?;
            if let Ok(dxgi) = buffer.cast::<IMFDXGIBuffer>() {
                let mut src: Option<ID3D11Texture2D> = None;
                dxgi.GetResource(&ID3D11Texture2D::IID, &mut src as *mut _ as *mut _)?;
                let src = src.ok_or_else(|| PlatformError::Os("decoder buffer has no texture".into()))?;
                let sub = dxgi.GetSubresourceIndex()?;
                let bx = D3D11_BOX { left: 0, top: 0, front: 0, right: size.width, bottom: size.height, back: 1 };
                self.dev.context.CopySubresourceRegion(&out, 0, 0, 0, 0, &src, sub, Some(&bx));
            } else {
                // System-memory output (software decode): NV12 with `stride`.
                let bytes = mf::sample_bytes(sample)?;
                let (w, h, stride) = (size.width as usize, size.height as usize, self.stride as usize);
                let coded_h = self.coded.height as usize;
                let mut packed = Vec::with_capacity(w * h * 3 / 2);
                for row in 0..h {
                    packed.extend_from_slice(&bytes[row * stride..row * stride + w]);
                }
                let uv = stride * coded_h;
                for row in 0..h / 2 {
                    packed.extend_from_slice(&bytes[uv + row * stride..uv + row * stride + w]);
                }
                self.dev.context.UpdateSubresource(&out, 0, None, packed.as_ptr() as *const _, w as u32, 0);
            }
        }
        Ok(GpuFrame { texture: out, size })
    }

    /// Returns the next decoded frame, None if the decoder wants more input.
    fn pull(&mut self) -> Result<Option<GpuFrame>, PlatformError> {
        loop {
            unsafe {
                let info = self.transform.GetOutputStreamInfo(0)?;
                let provides = (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32;
                let mut buf = MFT_OUTPUT_DATA_BUFFER::default();
                if info.dwFlags & provides == 0 {
                    let s = MFCreateSample()?;
                    s.AddBuffer(&MFCreateMemoryBuffer(info.cbSize)?)?;
                    buf.pSample = ManuallyDrop::new(Some(s));
                }
                let mut status = 0u32;
                let res = self.transform.ProcessOutput(0, std::slice::from_mut(&mut buf), &mut status);
                let sample = ManuallyDrop::take(&mut buf.pSample);
                ManuallyDrop::drop(&mut buf.pEvents);
                match res {
                    Ok(()) => {
                        let sample = sample.ok_or_else(|| PlatformError::Os("decoder returned no sample".into()))?;
                        return self.to_frame(&sample).map(Some);
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        self.pick_output_type()?;
                        log::info!("decoder stream change: display {:?}", self.display);
                    }
                    Err(e) => return Err(e.into()),
                }
            }
        }
    }
}

/// The visible area of a decoder output type (frame size minus alignment padding).
fn display_size(t: &IMFMediaType) -> Option<Size> {
    let mut area = MFVideoArea::default();
    let mut len = 0u32;
    unsafe {
        t.GetBlob(
            &MF_MT_MINIMUM_DISPLAY_APERTURE,
            std::slice::from_raw_parts_mut(&mut area as *mut _ as *mut u8, std::mem::size_of::<MFVideoArea>()),
            Some(&mut len),
        )
        .ok()?;
    }
    let (w, h) = (area.Area.cx as u32, area.Area.cy as u32);
    (w > 0 && h > 0).then_some(Size { width: w & !1, height: h & !1 })
}

impl Decoder for MfDecoder {
    type Output = GpuFrame;

    fn decode(&mut self, annexb: &[u8], ts_us: u64) -> Result<Option<GpuFrame>, PlatformError> {
        let sample = unsafe {
            let buffer = MFCreateMemoryBuffer(annexb.len() as u32)?;
            let mut p = std::ptr::null_mut();
            buffer.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(annexb.as_ptr(), p, annexb.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(annexb.len() as u32)?;
            let s = MFCreateSample()?;
            s.AddBuffer(&buffer)?;
            s.SetSampleTime(ts_us as i64 * 10)?;
            s
        };
        let mut latest = None;
        loop {
            match unsafe { self.transform.ProcessInput(0, &sample, 0) } {
                Ok(()) => break,
                // Full: take output first, then retry the input.
                Err(e) if e.code() == MF_E_NOTACCEPTING => match self.pull()? {
                    Some(f) => latest = Some(f),
                    None => return Err(PlatformError::Os("decoder neither accepts input nor gives output".into())),
                },
                Err(e) => return Err(e.into()),
            }
        }
        while let Some(f) = self.pull()? {
            latest = Some(f);
        }
        Ok(latest)
    }
}

impl Drop for MfDecoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.activate.ShutdownObject();
        }
    }
}

/// Average luma of an NV12 frame (reads it back through a staging texture). For tests.
pub fn read_nv12_luma_mean(dev: &D3DDevice, frame: &GpuFrame) -> Result<f64, PlatformError> {
    let (w, h) = (frame.size.width as usize, frame.size.height as usize);
    unsafe {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w as u32,
            Height: h as u32,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging = None;
        dev.device.CreateTexture2D(&desc, None, Some(&mut staging))?;
        let staging = staging.ok_or_else(|| PlatformError::Os("no staging texture".into()))?;
        dev.context.CopyResource(&staging, &frame.texture);
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        dev.context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
        let src = map.pData as *const u8;
        let mut sum = 0u64;
        for row in 0..h {
            let line = std::slice::from_raw_parts(src.add(row * map.RowPitch as usize), w);
            sum += line.iter().map(|&b| b as u64).sum::<u64>();
        }
        dev.context.Unmap(&staging, 0);
        Ok(sum as f64 / (w * h) as f64)
    }
}
