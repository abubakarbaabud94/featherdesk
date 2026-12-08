#![cfg(windows)]

use featherdesk_platform::windows::{D3DDevice, GpuFrame, MfDecoder, MfEncoder, read_nv12_luma_mean, solid_nv12};
use featherdesk_platform::{Decoder, Encoder, Size};

/// Encodes `n` gray frames of `size` and decodes every output; returns the decoded frames.
fn roundtrip(dev: &D3DDevice, enc: &mut MfEncoder, dec: &mut MfDecoder, size: Size, n: u64, start_ts: u64) -> Vec<GpuFrame> {
    let frame = solid_nv12(dev, size, 128, 128, 128).unwrap();
    let mut out = Vec::new();
    for i in 0..n {
        let ts = start_ts + i * 33_333;
        if let Some(e) = enc.encode(&frame, ts, i == 0).unwrap() {
            if let Some(d) = dec.decode(&e.data, e.ts_us).unwrap() {
                out.push(d);
            }
        }
    }
    out
}

#[test]
fn roundtrip_gray() {
    let dev = D3DDevice::new().unwrap();
    let hd = Size { width: 1280, height: 720 };
    let mut enc = MfEncoder::new(&dev, hd, 4_000_000, true).unwrap();
    let mut dec = MfDecoder::new(&dev).unwrap();
    let frames = roundtrip(&dev, &mut enc, &mut dec, hd, 10, 0);
    let last = frames.last().expect("no decoded frame");
    assert_eq!(last.size, hd);
    let mean = read_nv12_luma_mean(&dev, last).unwrap();
    assert!((mean - 128.0).abs() <= 10.0, "luma mean {mean}");
}

#[test]
fn size_change_midstream() {
    let dev = D3DDevice::new().unwrap();
    let hd = Size { width: 1280, height: 720 };
    let small = Size { width: 640, height: 360 };
    let mut enc = MfEncoder::new(&dev, hd, 4_000_000, true).unwrap();
    let mut dec = MfDecoder::new(&dev).unwrap();
    assert!(!roundtrip(&dev, &mut enc, &mut dec, hd, 10, 0).is_empty());
    enc.reconfigure(small).unwrap();
    let frames = roundtrip(&dev, &mut enc, &mut dec, small, 10, 10 * 33_333);
    assert_eq!(frames.last().expect("no decoded frame after size change").size, small);
}

/// Bug hunt: the loopback picture was darker than the screen. White (studio 235) must survive the codec.
#[test]
fn roundtrip_white() {
    let dev = D3DDevice::new().unwrap();
    let hd = Size { width: 1280, height: 720 };
    let mut enc = MfEncoder::new(&dev, hd, 4_000_000, true).unwrap();
    let mut dec = MfDecoder::new(&dev).unwrap();
    let frame = solid_nv12(&dev, hd, 235, 128, 128).unwrap();
    let mut last = None;
    for i in 0..10u64 {
        if let Some(e) = enc.encode(&frame, i * 33_333, i == 0).unwrap() {
            if let Some(d) = dec.decode(&e.data, e.ts_us).unwrap() {
                last = Some(d);
            }
        }
    }
    let mean = read_nv12_luma_mean(&dev, &last.expect("no decoded frame")).unwrap();
    assert!((mean - 235.0).abs() <= 4.0, "white luma {mean}");
}
