//! One QUIC bi-stream carrying length-prefixed protocol messages.

use featherdesk_proto::{ProtoError, decode, encode};
use serde::Serialize;
use serde::de::DeserializeOwned;
use iroh::endpoint::{ReadError, RecvStream, SendStream};
use tokio::sync::Mutex;

use crate::NetError;
use crate::session::{clean_or_err, write_err};

pub(crate) struct Framed {
    send: Mutex<SendStream>,
    recv: Mutex<Reader>,
}

struct Reader {
    stream: RecvStream,
    buf: Vec<u8>,
}

impl Framed {
    pub(crate) fn new(send: SendStream, recv: RecvStream) -> Framed {
        Framed { send: Mutex::new(send), recv: Mutex::new(Reader { stream: recv, buf: Vec::new() }) }
    }

    pub(crate) async fn send<T: Serialize>(&self, m: &T) -> Result<(), NetError> {
        let bytes = encode(m);
        self.send.lock().await.write_all(&bytes).await.map_err(write_err)
    }

    /// Next message; `None` when the peer closed cleanly.
    pub(crate) async fn recv<T: DeserializeOwned>(&self) -> Result<Option<T>, NetError> {
        let mut r = self.recv.lock().await;
        loop {
            match decode::<T>(&r.buf) {
                Ok((m, used)) => {
                    r.buf.drain(..used);
                    return Ok(Some(m));
                }
                Err(ProtoError::Incomplete) => {}
                Err(e) => return Err(e.into()),
            }
            let mut chunk = [0u8; 16 * 1024];
            match r.stream.read(&mut chunk).await {
                Ok(Some(n)) => r.buf.extend_from_slice(&chunk[..n]),
                Ok(None) => return Ok(None),
                Err(ReadError::ConnectionLost(e)) => return clean_or_err(e),
                Err(e) => return Err(NetError::Closed(e.to_string())),
            }
        }
    }

    /// Finishes the send side and waits (at most `wait`) until the peer has
    /// received everything sent on it.
    pub(crate) async fn finish(&self, wait: std::time::Duration) {
        let _ = tokio::time::timeout(wait, async {
            let mut s = self.send.lock().await;
            if s.finish().is_ok() {
                let _ = s.stopped().await;
            }
        })
        .await;
    }
}
