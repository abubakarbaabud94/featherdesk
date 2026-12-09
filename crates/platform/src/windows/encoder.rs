//! H.264 encoding with Media Foundation: a hardware MFT (async, GPU textures in)
//! when available, else Microsoft's software MFT (sync, system memory in).

use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
    D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Media::MediaFoundation::*;
use windows::core::Interface;

use super::mf::{self, pack, variant_bool, variant_u32};
use super::{D3DDevice, GpuFrame};
use crate::{EncodedFrame, Encoder, PlatformError, Size};

const FPS: u32 = 30;
const GOP: u32 = 60;
const FRAME_100NS: i64 = 10_000_000 / FPS as i64;
/// How long to wait for an async encoder to ask for input before giving up.
const INPUT_WAIT: Duration = Duration::from_secs(2);
/// How long to wait for output after feeding a frame; later output is
/// returned by a following `encode` call.
const OUTPUT_WAIT: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncoderKind {
    Hardware,
    Software,
}

pub struct MfEncoder {
    dev: D3DDevice,
    size: Size,
    bitrate: u32,
    allow_hardware: bool,
    kind: EncoderKind,
    activate: IMFActivate,
    transform: IMFTransform,
    events: Option<IMFMediaEventGenerator>,
    codec: Option<ICodecAPI>,
    _manager: Option<IMFDXGIDeviceManager>,
    staging: Option<ID3D11Texture2D>,
    need_input: u32,
    out: VecDeque<EncodedFrame>,
}

impl MfEncoder {
    pub fn new(dev: &D3DDevice, size: Size, bitrate_bps: u32, allow_hardware: bool) -> Result<MfEncoder, PlatformError> {
        mf::startup()?;
        if allow_hardware {
            let flags = MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER;
            for a in mf::enum_mfts(MFT_CATEGORY_VIDEO_ENCODER, flags, Some(MFVideoFormat_NV12), Some(MFVideoFormat_H264))? {
                match Self::setup(dev, a, EncoderKind::Hardware, size, bitrate_bps, allow_hardware) {
                    Ok(e) => return Ok(e),
                    Err(e) => log::warn!("hardware H.264 encoder rejected: {e}"),
                }
            }
            log::info!("no usable hardware H.264 encoder, using software");
        }
        let flags = MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER;
        for a in mf::enum_mfts(MFT_CATEGORY_VIDEO_ENCODER, flags, Some(MFVideoFormat_NV12), Some(MFVideoFormat_H264))? {
            match Self::setup(dev, a, EncoderKind::Software, size, bitrate_bps, allow_hardware) {
                Ok(e) => return Ok(e),
                Err(e) => log::warn!("software H.264 encoder rejected: {e}"),
            }
        }
        Err(PlatformError::NoEncoder)
    }

    /// Changes the target bitrate of a running encoder. Without `ICodecAPI`
    /// (some encoders) it does nothing.
    pub fn set_bitrate(&mut self, bps: u32) -> Result<(), PlatformError> {
        match &self.codec {
            Some(c) => unsafe { c.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &variant_u32(bps))? },
            None => log::debug!("this encoder cannot change its bitrate"),
        }
        Ok(())
    }

    pub fn kind(&self) -> EncoderKind {
        self.kind
    }

    fn setup(
        dev: &D3DDevice,
        activate: IMFActivate,
        kind: EncoderKind,
        size: Size,
        bitrate: u32,
        allow_hardware: bool,
    ) -> Result<MfEncoder, PlatformError> {
        unsafe {
            let transform: IMFTransform = activate.ActivateObject()?;
            let attrs = transform.GetAttributes().ok();
            let mut events = None;
            let mut manager = None;
            if let Some(attrs) = &attrs {
                if attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 0 {
                    attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
                    events = Some(transform.cast::<IMFMediaEventGenerator>()?);
                }
                let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            }
            if kind == EncoderKind::Hardware {
                let m = mf::device_manager(dev)?;
                transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, m.as_raw() as usize)?;
                manager = Some(m);
            }

            // Encoders want the output type first.
            let out = MFCreateMediaType()?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
            out.SetUINT64(&MF_MT_FRAME_SIZE, pack(size.width, size.height))?;
            out.SetUINT64(&MF_MT_FRAME_RATE, pack(FPS, 1))?;
            out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
            out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32)?;
            transform.SetOutputType(0, &out, 0)?;

            let inp = MFCreateMediaType()?;
            inp.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            inp.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            inp.SetUINT64(&MF_MT_FRAME_SIZE, pack(size.width, size.height))?;
            inp.SetUINT64(&MF_MT_FRAME_RATE, pack(FPS, 1))?;
            inp.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
            inp.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            transform.SetInputType(0, &inp, 0)?;

            let codec = transform.cast::<ICodecAPI>().ok();
            if let Some(c) = &codec {
                // Best effort: not every encoder supports every setting.
                let settings = [
                    (CODECAPI_AVLowLatencyMode, variant_bool(true)),
                    (CODECAPI_AVEncCommonRateControlMode, variant_u32(eAVEncCommonRateControlMode_CBR.0 as u32)),
                    (CODECAPI_AVEncCommonMeanBitRate, variant_u32(bitrate)),
                    (CODECAPI_AVEncMPVGOPSize, variant_u32(GOP)),
                    (CODECAPI_AVEncMPVDefaultBPictureCount, variant_u32(0)),
                ];
                for (api, v) in &settings {
                    if let Err(e) = c.SetValue(api, v) {
                        log::debug!("codec setting {api:?} not applied: {e}");
                    }
                }
            }
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            log::info!("H.264 encoder ready: {kind:?} {}x{} @ {} bps", size.width, size.height, bitrate);

            Ok(MfEncoder {
                dev: dev.clone(),
                size,
                bitrate,
                allow_hardware,
                kind,
                activate,
                transform,
                events,
                codec,
                _manager: manager,
                staging: None,
                need_input: 0,
                out: VecDeque::new(),
            })
        }
    }

    fn input_sample(&mut self, frame: &GpuFrame, ts_us: u64) -> Result<IMFSample, PlatformError> {
        unsafe {
            let sample = MFCreateSample()?;
            let buffer = if self.kind == EncoderKind::Hardware {
                MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, &frame.texture, 0, false)?
            } else {
                self.copy_to_memory(frame)?
            };
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(ts_us as i64 * 10)?;
            sample.SetSampleDuration(FRAME_100NS)?;
            Ok(sample)
        }
    }

    /// Software encoders take NV12 in system memory.
    fn copy_to_memory(&mut self, frame: &GpuFrame) -> Result<IMFMediaBuffer, PlatformError> {
        let (w, h) = (frame.size.width as usize, frame.size.height as usize);
        unsafe {
            if self.staging.is_none() {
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
                let mut t = None;
                self.dev.device.CreateTexture2D(&desc, None, Some(&mut t))?;
                self.staging = t;
            }
            let staging = self.staging.as_ref().expect("created above");
            self.dev.context.CopyResource(staging, &frame.texture);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            self.dev.context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            let len = w * h * 3 / 2;
            let buffer = MFCreateMemoryBuffer(len as u32)?;
            let mut dst = std::ptr::null_mut();
            buffer.Lock(&mut dst, None, None)?;
            let src = map.pData as *const u8;
            let pitch = map.RowPitch as usize;
            for row in 0..h {
                std::ptr::copy_nonoverlapping(src.add(row * pitch), dst.add(row * w), w);
            }
            let uv_src = src.add(pitch * h);
            let uv_dst = dst.add(w * h);
            for row in 0..h / 2 {
                std::ptr::copy_nonoverlapping(uv_src.add(row * pitch), uv_dst.add(row * w), w);
            }
            buffer.Unlock()?;
            buffer.SetCurrentLength(len as u32)?;
            self.dev.context.Unmap(staging, 0);
            Ok(buffer)
        }
    }

    /// Takes one output sample. Ok(false) when the encoder needs more input.
    fn pull_output(&mut self) -> Result<bool, PlatformError> {
        unsafe {
            let info = self.transform.GetOutputStreamInfo(0)?;
            let provides = (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32;
            let mut buf = MFT_OUTPUT_DATA_BUFFER::default();
            if info.dwFlags & provides == 0 {
                let s = MFCreateSample()?;
                let cap = info.cbSize.max(self.size.width * self.size.height * 3 / 2);
                s.AddBuffer(&MFCreateMemoryBuffer(cap)?)?;
                buf.pSample = ManuallyDrop::new(Some(s));
            }
            let mut status = 0u32;
            let res = self.transform.ProcessOutput(0, std::slice::from_mut(&mut buf), &mut status);
            let sample = ManuallyDrop::take(&mut buf.pSample);
            ManuallyDrop::drop(&mut buf.pEvents);
            match res {
                Ok(()) => {
                    let sample = sample.ok_or_else(|| PlatformError::Os("encoder returned no sample".into()))?;
                    let data = mf::sample_bytes(&sample)?;
                    let keyframe = mf::has_idr(&data);
                    self.out.push_back(EncodedFrame { data, keyframe, ts_us: mf::sample_ts_us(&sample) });
                    Ok(true)
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(false),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    let t = self.transform.GetOutputAvailableType(0, 0)?;
                    self.transform.SetOutputType(0, &t, 0)?;
                    Ok(true)
                }
                Err(e) => Err(e.into()),
            }
        }
    }

    /// Handles queued async events without blocking.
    fn pump(&mut self) -> Result<(), PlatformError> {
        let Some(events) = self.events.clone() else { return Ok(()) };
        loop {
            let ev = match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(ev) => ev,
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(()),
                Err(e) => return Err(e.into()),
            };
            let kind = unsafe { ev.GetType()? };
            if kind == METransformNeedInput.0 as u32 {
                self.need_input += 1;
            } else if kind == METransformHaveOutput.0 as u32 {
                self.pull_output()?;
            }
        }
    }
}

impl Encoder for MfEncoder {
    type Input = GpuFrame;

    fn encode(&mut self, input: &GpuFrame, ts_us: u64, force_keyframe: bool) -> Result<Option<EncodedFrame>, PlatformError> {
        if force_keyframe {
            if let Some(c) = &self.codec {
                if let Err(e) = unsafe { c.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &variant_u32(1)) } {
                    log::warn!("could not force a keyframe: {e}");
                }
            }
        }
        let sample = self.input_sample(input, ts_us)?;
        if self.events.is_some() {
            let start = Instant::now();
            self.pump()?;
            while self.need_input == 0 {
                if start.elapsed() > INPUT_WAIT {
                    return Err(PlatformError::Os("encoder stopped asking for input".into()));
                }
                std::thread::sleep(Duration::from_millis(1));
                self.pump()?;
            }
            unsafe { self.transform.ProcessInput(0, &sample, 0)? };
            self.need_input -= 1;
            let start = Instant::now();
            self.pump()?;
            while self.out.is_empty() && start.elapsed() < OUTPUT_WAIT {
                std::thread::sleep(Duration::from_millis(1));
                self.pump()?;
            }
        } else {
            unsafe { self.transform.ProcessInput(0, &sample, 0)? };
            while self.pull_output()? {}
        }
        Ok(self.out.pop_front())
    }

    fn poll(&mut self) -> Result<Option<EncodedFrame>, PlatformError> {
        self.pump()?;
        Ok(self.out.pop_front())
    }

    fn reconfigure(&mut self, size: Size) -> Result<(), PlatformError> {
        *self = MfEncoder::new(&self.dev, size, self.bitrate, self.allow_hardware)?;
        Ok(())
    }
}

impl Drop for MfEncoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.activate.ShutdownObject();
        }
    }
}

/// A solid-color NV12 frame (Y, U, V), for tests.
pub fn solid_nv12(dev: &D3DDevice, size: Size, y: u8, u: u8, v: u8) -> Result<GpuFrame, PlatformError> {
    let (w, h) = (size.width as usize, size.height as usize);
    let mut data = vec![y; w * h];
    for _ in 0..(w * h / 4) {
        data.push(u);
        data.push(v);
    }
    let desc = D3D11_TEXTURE2D_DESC {
        Width: size.width,
        Height: size.height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let init = D3D11_SUBRESOURCE_DATA { pSysMem: data.as_ptr() as *const _, SysMemPitch: w as u32, SysMemSlicePitch: 0 };
    let mut tex = None;
    unsafe { dev.device.CreateTexture2D(&desc, Some(&init), Some(&mut tex))? };
    Ok(GpuFrame { texture: tex.ok_or_else(|| PlatformError::Os("no texture".into()))?, size })
}
