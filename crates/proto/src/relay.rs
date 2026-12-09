//! Raw datagrams the apps send from their session socket: punches towards the
//! other app, and binds to the server's UDP relay. The first byte, 0x00, has
//! the QUIC fixed bit clear, so QUIC endpoints drop them.

/// Sent to the other app's candidates to open this side's NAT mapping.
pub const PUNCH: [u8; 8] = [0x00, b'f', b'd', b'p', b'u', b'n', b'c', b'h'];
/// Starts a relay bind packet; the 16-byte token follows.
pub const BIND_MAGIC: [u8; 8] = [0x00, b'f', b'd', b'r', b'e', b'l', b'a', b'y'];
pub const BIND_LEN: usize = 24;
/// At most this many candidate addresses per side are sent, punched or dialled.
pub const MAX_CANDIDATES: usize = 4;

/// Tells the relay "this address is the side holding `token`".
pub fn bind_packet(token: &[u8; 16]) -> [u8; BIND_LEN] {
    let mut p = [0u8; BIND_LEN];
    p[..8].copy_from_slice(&BIND_MAGIC);
    p[8..].copy_from_slice(token);
    p
}

/// The token of a bind packet; `None` for any other datagram.
pub fn parse_bind(d: &[u8]) -> Option<[u8; 16]> {
    if d.len() != BIND_LEN || d[..8] != BIND_MAGIC {
        return None;
    }
    d[8..].try_into().ok()
}

/// What a TCP tunnel to the server is for; its first frame.
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum TunnelOpen {
    /// Carries the app's signal link to the server.
    Signal,
    /// One end of the relay allocation holding `token`.
    Relay { token: [u8; 16] },
}

/// A tunnel with no datagram either way for this long is closed.
pub const TUNNEL_IDLE_SECS: u64 = 30;

/// One datagram as a tunnel frame: a big-endian `u16` length, then the bytes.
pub fn tunnel_frame(payload: &[u8]) -> Vec<u8> {
    let len = u16::try_from(payload.len()).expect("a tunnel datagram fits in 64 KB");
    let mut f = Vec::with_capacity(2 + payload.len());
    f.extend_from_slice(&len.to_be_bytes());
    f.extend_from_slice(payload);
    f
}

/// The first whole frame in `buf`: its payload and the bytes it used.
pub fn split_frame(buf: &[u8]) -> Option<(&[u8], usize)> {
    let len = u16::from_be_bytes(buf.get(..2)?.try_into().ok()?) as usize;
    let payload = buf.get(2..2 + len)?;
    Some((payload, 2 + len))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bind_packet_roundtrips() {
        let t = [7u8; 16];
        assert_eq!(parse_bind(&bind_packet(&t)), Some(t));
    }

    #[test]
    fn frame_roundtrip() {
        let f = tunnel_frame(b"abc");
        assert_eq!(f, vec![0, 3, b'a', b'b', b'c']);
        assert_eq!(split_frame(&f), Some((&b"abc"[..], 5)));
    }

    #[test]
    fn split_frame_waits_for_whole_frame() {
        assert_eq!(split_frame(&[0, 3, b'a']), None);
        assert_eq!(split_frame(&[0]), None);
        assert_eq!(split_frame(&[]), None);
    }

    #[test]
    fn two_frames_split_in_order() {
        let mut buf = tunnel_frame(b"one");
        buf.extend(tunnel_frame(b"second"));
        let (a, used) = split_frame(&buf).unwrap();
        assert_eq!(a, b"one");
        let (b, used2) = split_frame(&buf[used..]).unwrap();
        assert_eq!(b, b"second");
        assert_eq!(used + used2, buf.len());
    }

    #[test]
    fn tunnel_open_roundtrip() {
        for m in [TunnelOpen::Signal, TunnelOpen::Relay { token: [9; 16] }] {
            let bytes = postcard::to_allocvec(&m).unwrap();
            assert_eq!(postcard::from_bytes::<TunnelOpen>(&bytes).unwrap(), m);
        }
    }

    #[test]
    fn parse_bind_rejects_other_datagrams() {
        let p = bind_packet(&[3u8; 16]);
        assert_eq!(parse_bind(&PUNCH), None);
        assert_eq!(parse_bind(&p[..23]), None);
        let mut long = p.to_vec();
        long.push(0);
        assert_eq!(parse_bind(&long), None);
        let mut changed = p;
        changed[0] = 0x40;
        assert_eq!(parse_bind(&changed), None);
    }
}
