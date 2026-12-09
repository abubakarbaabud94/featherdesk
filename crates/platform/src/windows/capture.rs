use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D11::{D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709, DXGI_FORMAT_B8G8R8A8_UNORM,
    DXGI_FORMAT_NV12,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIDevice, IDXGIOutput1,
    IDXGIOutputDuplication, IDXGIResource,
};
use windows::core::Interface;

use super::vp::{VideoProcessor, texture};
use super::{D3DDevice, GpuFrame};
use crate::{CaptureEvent, Capturer, MAX_ENCODE_SIZE, PlatformError, Rect, Rotation, Size, encode_size, oriented};

/// How many NV12 output textures rotate. A consumer may still hold the previous
/// frame (an async hardware encoder does) while the next one is written.
const RING: usize = 3;
/// While the desktop is unavailable (lock screen, UAC prompt, display mode
/// change) duplication is retried at most this often; meanwhile `next` reports
/// `Timeout`, so the picture freezes instead of the session ending.
const RETRY_EVERY: Duration = Duration::from_millis(250);

/// Captures one monitor with DXGI Desktop Duplication and hands out NV12 frames
/// scaled to the encode size, converted on the GPU.
pub struct DxgiCapturer {
    dev: D3DDevice,
    monitor: u32,
    /// None while the desktop is unavailable.
    st: Option<State>,
    size: Size,
    last_try: Instant,
}

struct State {
    dup: IDXGIOutputDuplication,
    /// Desktop size as duplicated (before rotation and scaling).
    native: Size,
    /// Where this monitor sits on the virtual desktop.
    rect: Rect,
    size: Size,
    /// Copy of the desktop, only on drivers that refuse the duplicated texture
    /// as video processor input.
    bgra: Option<ID3D11Texture2D>,
    ring: Vec<ID3D11Texture2D>,
    next: usize,
    vp: VideoProcessor,
    holding: bool,
}

impl DxgiCapturer {
    pub fn new(dev: &D3DDevice, monitor: u32) -> Result<DxgiCapturer, PlatformError> {
        let st = State::new(dev, monitor)?;
        let size = st.size;
        Ok(DxgiCapturer { dev: dev.clone(), monitor, st: Some(st), size, last_try: Instant::now() })
    }

    /// Where the captured monitor sits on the virtual desktop, in pixels;
    /// None while the desktop is unavailable. Changes after `Reset`.
    pub fn desktop_rect(&self) -> Option<Rect> {
        self.st.as_ref().map(|s| s.rect)
    }

    /// The monitor being captured (it changes if that one was unplugged).
    pub fn monitor(&self) -> u32 {
        self.monitor
    }

    /// Tries to get the desktop back. `Reset` on success, `Timeout` otherwise.
    fn retry(&mut self, timeout_ms: u32) -> CaptureEvent<GpuFrame> {
        let wait = RETRY_EVERY.saturating_sub(self.last_try.elapsed());
        std::thread::sleep(wait.min(Duration::from_millis(timeout_ms as u64)));
        if self.last_try.elapsed() < RETRY_EVERY {
            return CaptureEvent::Timeout;
        }
        self.last_try = Instant::now();
        let count = list_monitors(&self.dev).map(|l| l.len()).unwrap_or(0);
        let monitor = retry_monitor(self.monitor, count);
        if monitor != self.monitor {
            log::info!("monitor {} is gone, capturing monitor {}", self.monitor + 1, monitor + 1);
            self.monitor = monitor;
        }
        match State::new(&self.dev, self.monitor) {
            Ok(st) => {
                self.size = st.size;
                self.st = Some(st);
                log::info!("desktop available again at {:?}", self.size);
                CaptureEvent::Reset(self.size)
            }
            Err(e) => {
                log::debug!("desktop still unavailable: {e}");
                CaptureEvent::Timeout
            }
        }
    }
}

/// The monitor to retry: the same one while it exists, else the first (it
/// was unplugged). With no monitor listed at all (secure desktop), the same.
fn retry_monitor(monitor: u32, count: usize) -> u32 {
    if count == 0 || (monitor as usize) < count { monitor } else { 0 }
}

/// One monitor, as `list_monitors` sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorDesc {
    pub width: u32,
    pub height: u32,
    /// The main display: its desktop area starts at (0, 0).
    pub primary: bool,
}

/// Indices of the outputs that are part of the desktop, given whether each is.
fn attached(on_desktop: &[bool]) -> Vec<u32> {
    on_desktop.iter().enumerate().filter(|(_, on)| **on).map(|(i, _)| i as u32).collect()
}

/// The device's outputs that show part of the desktop: monitor `i` of
/// `list_monitors` and `DxgiCapturer::new` is the `i`-th of these.
fn desktop_outputs(dev: &D3DDevice) -> Result<Vec<windows::Win32::Graphics::Dxgi::IDXGIOutput>, PlatformError> {
    unsafe {
        let adapter = dev.device.cast::<IDXGIDevice>()?.GetAdapter()?;
        let mut all = Vec::new();
        // EnumOutputs fails with DXGI_ERROR_NOT_FOUND past the last one.
        while let Ok(output) = adapter.EnumOutputs(all.len() as u32) {
            all.push(output);
        }
        let on: Vec<bool> = all.iter().map(|o| o.GetDesc().is_ok_and(|d| d.AttachedToDesktop.as_bool())).collect();
        Ok(attached(&on).into_iter().map(|i| all[i as usize].clone()).collect())
    }
}

/// The monitors `DxgiCapturer::new(dev, i)` can open, in the same order.
/// Only those of the capture device's graphics card.
pub fn list_monitors(dev: &D3DDevice) -> Result<Vec<MonitorDesc>, PlatformError> {
    let mut list = Vec::new();
    for output in desktop_outputs(dev)? {
        let d = unsafe { output.GetDesc()? }.DesktopCoordinates;
        list.push(MonitorDesc {
            width: (d.right - d.left) as u32,
            height: (d.bottom - d.top) as u32,
            // Windows puts the main display at the desktop's origin.
            primary: d.left == 0 && d.top == 0,
        });
    }
    Ok(list)
}

impl State {
    fn new(dev: &D3DDevice, monitor: u32) -> Result<State, PlatformError> {
        unsafe {
            let output: IDXGIOutput1 = desktop_outputs(dev)?
                .into_iter()
                .nth(monitor as usize)
                .ok_or_else(|| PlatformError::Os(format!("no monitor {}", monitor + 1)))?
                .cast()?;
            let d = output.GetDesc()?.DesktopCoordinates;
            let rect = Rect { left: d.left, top: d.top, right: d.right, bottom: d.bottom };
            let dup = output.DuplicateOutput(&dev.device)?;
            let desc = dup.GetDesc();
            let native = Size { width: desc.ModeDesc.Width, height: desc.ModeDesc.Height };
            let rotation = Rotation::from_dxgi(desc.Rotation.0);
            let size = encode_size(oriented(native, rotation), MAX_ENCODE_SIZE);
            let ring = (0..RING)
                .map(|_| texture(dev, size, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET))
                .collect::<Result<Vec<_>, _>>()?;
            let vp = VideoProcessor::new(
                dev,
                native,
                size,
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
            )?;
            vp.set_rotation(rotation);
            Ok(State { dup, native, rect, size, bgra: None, ring, next: 0, vp, holding: false })
        }
    }
}

impl Capturer for DxgiCapturer {
    type Frame = GpuFrame;

    fn size(&self) -> Size {
        self.size
    }

    fn next(&mut self, timeout_ms: u32) -> Result<CaptureEvent<GpuFrame>, PlatformError> {
        let Some(st) = self.st.as_mut() else {
            return Ok(self.retry(timeout_ms));
        };
        unsafe {
            if st.holding {
                let _ = st.dup.ReleaseFrame();
                st.holding = false;
            }
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res: Option<IDXGIResource> = None;
            match st.dup.AcquireNextFrame(timeout_ms, &mut info, &mut res) {
                Ok(()) => st.holding = true,
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(CaptureEvent::Timeout),
                Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                    log::info!("display access lost (mode change, lock screen or UAC)");
                    self.st = None;
                    self.last_try = Instant::now() - RETRY_EVERY;
                    return Ok(self.retry(timeout_ms));
                }
                Err(e) => return Err(e.into()),
            }
            // Only the mouse moved: the image is unchanged.
            if info.LastPresentTime == 0 {
                return Ok(CaptureEvent::Timeout);
            }
            let desktop: ID3D11Texture2D = res.ok_or_else(|| PlatformError::Os("no desktop resource".into()))?.cast()?;
            let out = st.ring[st.next].clone();
            st.next = (st.next + 1) % RING;
            // Convert straight from the duplicated texture: no full-size copy to
            // keep in memory. Drivers that refuse it as video input get a copy.
            if st.bgra.is_none() && st.vp.blt(&desktop, &out, None).is_err() {
                log::info!("desktop texture is not a video input here; converting through a copy");
                st.bgra = Some(texture(
                    &self.dev,
                    st.native,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE,
                )?);
            }
            if let Some(bgra) = &st.bgra {
                self.dev.context.CopyResource(bgra, &desktop);
                st.vp.blt(bgra, &out, None)?;
            }
            let _ = st.dup.ReleaseFrame();
            st.holding = false;
            Ok(CaptureEvent::Frame(GpuFrame { texture: out, size: st.size }))
        }
    }
}

#[cfg(test)]
mod retry_tests {
    use super::retry_monitor;

    #[test]
    fn only_outputs_on_the_desktop_are_monitors() {
        // A laptop panel switched off ("second screen only") is still an output.
        assert_eq!(super::attached(&[false, true, true]), vec![1, 2]);
        assert_eq!(super::attached(&[]), Vec::<u32>::new());
    }

    #[test]
    fn unplugged_monitor_falls_back_to_the_first() {
        assert_eq!(retry_monitor(1, 2), 1); // still there: keep waiting for it
        assert_eq!(retry_monitor(1, 1), 0); // gone: the first monitor
        assert_eq!(retry_monitor(0, 0), 0); // nothing at all (secure desktop): keep trying 0
    }
}
