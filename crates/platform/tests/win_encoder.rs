#![cfg(windows)]
mod common;

use common::{nal_types, sps_size};
use featherdesk_platform::windows::{D3DDevice, EncoderKind, MfEncoder, solid_nv12};
use featherdesk_platform::{EncodedFrame, Encoder, Size};

const HD: Size = Size { width: 1280, height: 720 };

/// Feeds gray frames until the encoder produces output (at most `max` inputs).
fn first_output(enc: &mut MfEncoder, dev: &D3DDevice, size: Size, max: u64, force_first: bool) -> EncodedFrame {
    let frame = solid_nv12(dev, size, 128, 128, 128).unwrap();
    for i in 0..max {
        if let Some(out) = enc.encode(&frame, i * 33_333, force_first && i == 0).unwrap() {
            return out;
        }
    }
    panic!("no output after {max} frames");
}

fn assert_idr_with_headers(out: &EncodedFrame) {
    assert!(out.keyframe, "first output must be a keyframe");
    assert!(out.data.starts_with(&[0, 0, 0, 1]) || out.data.starts_with(&[0, 0, 1]), "not Annex-B");
    let t = nal_types(&out.data);
    for want in [7, 8, 5] {
        assert!(t.contains(&want), "NAL type {want} missing, got {t:?}");
    }
}

#[test]
fn first_output_is_idr_with_sps_pps_hardware() {
    let dev = D3DDevice::new().unwrap();
    let mut enc = MfEncoder::new(&dev, HD, 4_000_000, true).unwrap();
    eprintln!("encoder kind: {:?}", enc.kind());
    assert_idr_with_headers(&first_output(&mut enc, &dev, HD, 10, false));
}

#[test]
fn first_output_is_idr_with_sps_pps_software() {
    let dev = D3DDevice::new().unwrap();
    let mut enc = MfEncoder::new(&dev, HD, 4_000_000, false).unwrap();
    assert_idr_with_headers(&first_output(&mut enc, &dev, HD, 10, false));
}

#[test]
fn software_fallback_works() {
    let dev = D3DDevice::new().unwrap();
    let mut enc = MfEncoder::new(&dev, HD, 4_000_000, false).unwrap();
    assert_eq!(enc.kind(), EncoderKind::Software);
    first_output(&mut enc, &dev, HD, 10, false);
}

#[test]
fn force_keyframe_gives_idr() {
    for hw in [true, false] {
        let dev = D3DDevice::new().unwrap();
        let mut enc = MfEncoder::new(&dev, HD, 4_000_000, hw).unwrap();
        let frame = solid_nv12(&dev, HD, 128, 128, 128).unwrap();
        let mut ts = 0;
        let mut outputs = 0;
        // Get past the initial keyframe with 5 normal frames' worth of output.
        while outputs < 5 {
            if enc.encode(&frame, ts, false).unwrap().is_some() {
                outputs += 1;
            }
            ts += 33_333;
            assert!(ts < 100 * 33_333, "encoder stalled");
        }
        let mut got_idr = false;
        let mut seen = 0;
        let mut force = true;
        while seen < 3 {
            if let Some(out) = enc.encode(&frame, ts, force).unwrap() {
                seen += 1;
                got_idr |= out.keyframe;
            }
            force = false;
            ts += 33_333;
        }
        assert!(got_idr, "no keyframe within 3 outputs after forcing (hardware={hw})");
    }
}

#[test]
fn reconfigure_changes_size() {
    let dev = D3DDevice::new().unwrap();
    let mut enc = MfEncoder::new(&dev, HD, 4_000_000, true).unwrap();
    first_output(&mut enc, &dev, HD, 10, false);
    let small = Size { width: 640, height: 360 };
    enc.reconfigure(small).unwrap();
    let out = first_output(&mut enc, &dev, small, 10, true);
    assert!(out.keyframe);
    assert_eq!(sps_size(&out.data), (640, 360));
}

#[test]
fn set_bitrate_keeps_encoding() {
    let dev = D3DDevice::new().unwrap();
    let mut enc = MfEncoder::new(&dev, HD, 4_000_000, true).unwrap();
    first_output(&mut enc, &dev, HD, 10, false);
    enc.set_bitrate(1_000_000).unwrap();
    let frame = solid_nv12(&dev, HD, 90, 128, 128).unwrap();
    let mut outputs = 0;
    for i in 10..40u64 {
        if enc.encode(&frame, i * 33_333, false).unwrap().is_some() {
            outputs += 1;
        }
    }
    assert!(outputs >= 1, "no output after set_bitrate");
}
