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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bind_packet_roundtrips() {
        let t = [7u8; 16];
        assert_eq!(parse_bind(&bind_packet(&t)), Some(t));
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
