//! Helpers to inspect H.264 Annex-B output in tests.
#![allow(dead_code)]

/// NAL unit payloads (header byte first) in an Annex-B byte stream.
pub fn nal_units(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::new();
    for (k, &s) in starts.iter().enumerate() {
        let mut e = if k + 1 < starts.len() { starts[k + 1] - 3 } else { data.len() };
        while e > s && data[e - 1] == 0 {
            e -= 1; // zero of a following 4-byte start code
        }
        out.push(&data[s..e]);
    }
    out
}

pub fn nal_types(data: &[u8]) -> Vec<u8> {
    nal_units(data).iter().filter(|n| !n.is_empty()).map(|n| n[0] & 0x1F).collect()
}

struct Bits {
    b: Vec<u8>,
    pos: usize,
}

impl Bits {
    fn u(&mut self, n: usize) -> u32 {
        let mut v = 0;
        for _ in 0..n {
            let bit = (self.b[self.pos / 8] >> (7 - self.pos % 8)) & 1;
            v = (v << 1) | bit as u32;
            self.pos += 1;
        }
        v
    }
    fn ue(&mut self) -> u32 {
        let mut zeros = 0;
        while self.u(1) == 0 {
            zeros += 1;
        }
        (1 << zeros) - 1 + self.u(zeros)
    }
    fn se(&mut self) -> i32 {
        let k = self.ue() as i32;
        if k % 2 == 1 { (k + 1) / 2 } else { -(k / 2) }
    }
}

/// Display size (width, height) from the first SPS in `data`.
pub fn sps_size(data: &[u8]) -> (u32, u32) {
    let sps = nal_units(data).into_iter().find(|n| !n.is_empty() && n[0] & 0x1F == 7).expect("no SPS");
    // Remove emulation-prevention bytes (00 00 03 -> 00 00).
    let mut rbsp = Vec::new();
    let mut zeros = 0;
    for &x in &sps[1..] {
        if zeros >= 2 && x == 3 {
            zeros = 0;
            continue;
        }
        zeros = if x == 0 { zeros + 1 } else { 0 };
        rbsp.push(x);
    }
    let mut r = Bits { b: rbsp, pos: 0 };
    let profile = r.u(8);
    r.u(16); // constraint flags + level
    r.ue(); // sps id
    let mut chroma = 1;
    if [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135].contains(&profile) {
        chroma = r.ue();
        if chroma == 3 {
            r.u(1);
        }
        r.ue();
        r.ue();
        r.u(1);
        assert_eq!(r.u(1), 0, "scaling matrices not supported by this test helper");
    }
    r.ue(); // log2_max_frame_num
    match r.ue() {
        0 => {
            r.ue();
        }
        1 => {
            r.u(1);
            r.se();
            r.se();
            for _ in 0..r.ue() {
                r.se();
            }
        }
        _ => {}
    }
    r.ue(); // max refs
    r.u(1);
    let w_mbs = r.ue() + 1;
    let h_units = r.ue() + 1;
    let frame_mbs_only = r.u(1);
    if frame_mbs_only == 0 {
        r.u(1);
    }
    r.u(1);
    let (mut cl, mut cr, mut ct, mut cb) = (0, 0, 0, 0);
    if r.u(1) == 1 {
        cl = r.ue();
        cr = r.ue();
        ct = r.ue();
        cb = r.ue();
    }
    let (cx, cy) = if chroma == 0 { (1, 2 - frame_mbs_only) } else { (2, 2 * (2 - frame_mbs_only)) };
    let width = w_mbs * 16 - cx * (cl + cr);
    let height = (2 - frame_mbs_only) * h_units * 16 - cy * (ct + cb);
    (width, height)
}
