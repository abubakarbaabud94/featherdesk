//! Media Foundation plumbing shared by the encoder and the decoder.

use std::mem::ManuallyDrop;
use std::sync::Once;

use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::Variant::{VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_BOOL, VT_UI4};
use windows::core::GUID;

use super::D3DDevice;
use crate::PlatformError;

/// COM (multithreaded) for the calling thread, and Media Foundation once per process.
pub(crate) fn startup() -> Result<(), PlatformError> {
    static MF: Once = Once::new();
    unsafe {
        // Already initialized (in any mode) is fine.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let mut res = Ok(());
    MF.call_once(|| unsafe {
        res = MFStartup(MF_VERSION, MFSTARTUP_LITE).map_err(PlatformError::from);
    });
    res
}

pub(crate) fn pack(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | lo as u64
}

fn variant(vt: windows::Win32::System::Variant::VARENUM, value: VARIANT_0_0_0) -> VARIANT {
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                vt,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: value,
            }),
        },
    }
}

pub(crate) fn variant_u32(v: u32) -> VARIANT {
    variant(VT_UI4, VARIANT_0_0_0 { ulVal: v })
}

pub(crate) fn variant_bool(b: bool) -> VARIANT {
    let v = if b { -1i16 } else { 0 };
    variant(VT_BOOL, VARIANT_0_0_0 { boolVal: windows::Win32::Foundation::VARIANT_BOOL(v) })
}

/// MFTs of `category` converting `input` to `output`, best first.
pub(crate) fn enum_mfts(
    category: GUID,
    flags: MFT_ENUM_FLAG,
    input: Option<GUID>,
    output: Option<GUID>,
) -> Result<Vec<IMFActivate>, PlatformError> {
    let in_info = input.map(|s| MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: s });
    let out_info = output.map(|s| MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: s });
    let mut ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    unsafe {
        MFTEnumEx(
            category,
            flags,
            in_info.as_ref().map(|i| i as *const _),
            out_info.as_ref().map(|i| i as *const _),
            &mut ptr,
            &mut count,
        )?;
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count as usize {
            if let Some(a) = std::ptr::read(ptr.add(i)) {
                out.push(a);
            }
        }
        if !ptr.is_null() {
            CoTaskMemFree(Some(ptr as *const _));
        }
        Ok(out)
    }
}

pub(crate) fn device_manager(dev: &D3DDevice) -> Result<IMFDXGIDeviceManager, PlatformError> {
    let mut token = 0u32;
    let mut manager = None;
    unsafe {
        MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
        let manager = manager.ok_or_else(|| PlatformError::Os("no DXGI device manager".into()))?;
        manager.ResetDevice(&dev.device, token)?;
        Ok(manager)
    }
}

/// All bytes of a sample's buffers.
pub(crate) fn sample_bytes(sample: &IMFSample) -> Result<Vec<u8>, PlatformError> {
    unsafe {
        let buf = sample.ConvertToContiguousBuffer()?;
        let mut p = std::ptr::null_mut();
        let mut len = 0u32;
        buf.Lock(&mut p, None, Some(&mut len))?;
        let v = std::slice::from_raw_parts(p, len as usize).to_vec();
        buf.Unlock()?;
        Ok(v)
    }
}

/// Sample time in microseconds (MF uses 100 ns units).
pub(crate) fn sample_ts_us(sample: &IMFSample) -> u64 {
    unsafe { sample.GetSampleTime().map(|t| (t.max(0) / 10) as u64).unwrap_or(0) }
}

/// Whether an Annex-B access unit contains an IDR slice (NAL type 5).
pub(crate) fn has_idr(data: &[u8]) -> bool {
    data.windows(4).any(|w| w[0] == 0 && w[1] == 0 && w[2] == 1 && w[3] & 0x1F == 5)
}
