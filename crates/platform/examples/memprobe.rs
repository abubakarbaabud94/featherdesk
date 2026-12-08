//! Prints this process's memory after each stage of the client pipeline,
//! to find where the client's RAM goes. `cargo run --release --example memprobe [sw]`

#[cfg(windows)]
fn main() {
    use featherdesk_platform::windows::{D3DDevice, DxgiCapturer, MfEncoder};
    use featherdesk_platform::{CaptureEvent, Capturer, Encoder};
    use std::time::{Duration, Instant};

    #[repr(C)]
    #[derive(Default)]
    struct Pmc {
        cb: u32,
        page_faults: u32,
        peak_ws: usize,
        ws: usize,
        qpp: usize,
        qp: usize,
        qnpp: usize,
        qnp: usize,
        pagefile: usize,
        peak_pagefile: usize,
        private: usize,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn K32GetProcessMemoryInfo(p: isize, c: *mut Pmc, cb: u32) -> i32;
        fn K32EmptyWorkingSet(p: isize) -> i32;
    }
    let mb = |x: usize| x as f64 / 1048576.0;
    let report = |stage: &str| {
        std::thread::sleep(Duration::from_millis(300));
        let mut c = Pmc { cb: std::mem::size_of::<Pmc>() as u32, ..Default::default() };
        unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
        println!("{stage:<28} ws {:7.1} MB   private {:7.1} MB", mb(c.ws), mb(c.private));
    };

    let mode = std::env::args().nth(1).unwrap_or_default();
    let hw = mode != "sw";
    featherdesk_platform::windows::set_dpi_aware();
    report("start");
    if let Some(dims) = mode.strip_prefix("enc") {
        // enc1280x720: hardware encoder alone at that size, 90 frames.
        let (w, h) = dims.split_once('x').unwrap();
        let size = featherdesk_platform::Size { width: w.parse().unwrap(), height: h.parse().unwrap() };
        let dev = D3DDevice::new().unwrap();
        report("d3d11 device");
        let mut enc = MfEncoder::new(&dev, size, 4_000_000, true).unwrap();
        report(&format!("encoder {:?} {dims}", enc.kind()));
        let f = featherdesk_platform::windows::solid_nv12(&dev, size, 128, 128, 128).unwrap();
        for i in 0..90u64 {
            let _ = enc.encode(&f, i * 33_000, i == 0).unwrap();
            std::thread::sleep(Duration::from_millis(10));
        }
        report("after 90 frames");
        return;
    }
    if mode == "parts" || mode == "parts-novideo" {
        parts(mode == "parts", &report);
        return;
    }
    let dev = D3DDevice::new().unwrap();
    report("d3d11 device");
    let mut cap = DxgiCapturer::new(&dev, 0).unwrap();
    report("capturer (dup + vp + ring)");
    let mut enc = MfEncoder::new(&dev, cap.size(), 4_000_000, hw).unwrap();
    report(&format!("encoder {:?}", enc.kind()));
    let start = Instant::now();
    let mut last = None;
    let mut frames = 0;
    while start.elapsed() < Duration::from_secs(5) {
        match cap.next(33).unwrap() {
            CaptureEvent::Frame(f) => {
                let _ = enc.encode(&f, start.elapsed().as_micros() as u64, frames == 0).unwrap();
                last = Some(f);
                frames += 1;
            }
            _ => {
                if let Some(f) = &last {
                    let _ = enc.encode(f, start.elapsed().as_micros() as u64, false).unwrap();
                    frames += 1;
                }
            }
        }
    }
    report(&format!("after {frames} frames"));
    unsafe { K32EmptyWorkingSet(GetCurrentProcess()) };
    report("after EmptyWorkingSet");
    std::thread::sleep(Duration::from_secs(2));
    report("2 s later (idle)");
}

/// Device, duplication and textures one at a time.
#[cfg(windows)]
fn parts(video: bool, report: &dyn Fn(&str)) {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::*;
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    use windows::Win32::Graphics::Dxgi::*;
    use windows::core::Interface;
    unsafe {
        let mut flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
        if video {
            flags |= D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
        }
        let mut device: Option<ID3D11Device> = None;
        D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), flags, Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]), D3D11_SDK_VERSION, Some(&mut device), None, None).unwrap();
        let device = device.unwrap();
        report(if video { "device (VIDEO_SUPPORT)" } else { "device (no VIDEO_SUPPORT)" });
        let dxgi: IDXGIDevice = device.cast().unwrap();
        let output: IDXGIOutput1 = dxgi.GetAdapter().unwrap().EnumOutputs(0).unwrap().cast().unwrap();
        let dup = output.DuplicateOutput(&device).unwrap();
        let d = dup.GetDesc();
        report("DuplicateOutput");
        let mk = |w: u32, h: u32, f: DXGI_FORMAT, bind: D3D11_BIND_FLAG| {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w, Height: h, MipLevels: 1, ArraySize: 1, Format: f,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_DEFAULT,
                BindFlags: bind.0 as u32, CPUAccessFlags: 0, MiscFlags: 0,
            };
            let mut t = None;
            device.CreateTexture2D(&desc, None, Some(&mut t)).unwrap();
            t.unwrap()
        };
        let (w, h) = (d.ModeDesc.Width, d.ModeDesc.Height);
        let _bgra = mk(w, h, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE);
        report(&format!("BGRA {w}x{h}"));
        let _ring: Vec<_> = (0..3).map(|_| mk(1728, 1080, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET)).collect();
        report("3x NV12 1728x1080");
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut res = None;
        for _ in 0..30 {
            if dup.AcquireNextFrame(100, &mut info, &mut res).is_ok() {
                let _ = dup.ReleaseFrame();
            }
        }
        report("after 30 AcquireNextFrame");
        if video {
            let vd: ID3D11VideoDevice = device.cast().unwrap();
            let cd = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputWidth: w, InputHeight: h, OutputWidth: 1728, OutputHeight: 1080,
                Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL, ..Default::default()
            };
            let en = vd.CreateVideoProcessorEnumerator(&cd).unwrap();
            report("VP enumerator");
            let _vp = vd.CreateVideoProcessor(&en, 0).unwrap();
            report("VP");
        }
    }
}

#[cfg(not(windows))]
fn main() {}
