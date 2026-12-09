use featherdesk_proto::{MAX_MESSAGE_LEN, Message, PROTOCOL_VERSION, ProtoError, VideoFrame, decode_frame, encode_frame};
use tokio::sync::Mutex;

use crate::NetError;
use crate::framed::Framed;

/// One encrypted connection between a client and a controller: a control
/// bi-stream for `Message`s plus one uni-stream per video frame.
pub struct Session {
    endpoint: quinn::Endpoint,
    conn: quinn::Connection,
    ctl: Framed,
    /// The video frame being received; kept across cancelled `recv_frame` calls.
    frame: Mutex<Option<(quinn::RecvStream, Vec<u8>)>>,
}

impl Session {
    /// Controller side: opens the control stream and speaks first.
    pub(crate) async fn open(endpoint: quinn::Endpoint, conn: quinn::Connection) -> Result<Session, NetError> {
        let (send, recv) = conn.open_bi().await.map_err(conn_err)?;
        let s = Session::new(endpoint, conn, send, recv);
        s.send(&Message::Hello { version: PROTOCOL_VERSION }).await?;
        s.expect_hello().await?;
        Ok(s)
    }

    /// Client side: accepts the control stream and answers.
    pub(crate) async fn accept(endpoint: quinn::Endpoint, conn: quinn::Connection) -> Result<Session, NetError> {
        let (send, recv) = conn.accept_bi().await.map_err(conn_err)?;
        let s = Session::new(endpoint, conn, send, recv);
        s.expect_hello().await?;
        s.send(&Message::Hello { version: PROTOCOL_VERSION }).await?;
        Ok(s)
    }

    fn new(endpoint: quinn::Endpoint, conn: quinn::Connection, send: quinn::SendStream, recv: quinn::RecvStream) -> Session {
        Session {
            endpoint,
            conn,
            ctl: Framed::new(send, recv),
            frame: Mutex::new(None),
        }
    }

    async fn expect_hello(&self) -> Result<(), NetError> {
        match self.recv().await? {
            Some(Message::Hello { version }) if version == PROTOCOL_VERSION => Ok(()),
            Some(Message::Hello { version }) => {
                self.close("protocol version mismatch");
                Err(NetError::VersionMismatch { ours: PROTOCOL_VERSION, theirs: version })
            }
            Some(other) => Err(NetError::Other(format!("expected Hello, got {other:?}"))),
            None => Err(NetError::Closed("closed before Hello".into())),
        }
    }

    /// Controller side: proves it knows the client's session secret. Send
    /// this first; the client ignores the connection otherwise.
    pub async fn authenticate(&self, secret: &crate::Secret) -> Result<(), NetError> {
        self.send(&Message::Auth { secret: secret.0 }).await
    }

    pub async fn send(&self, m: &Message) -> Result<(), NetError> {
        self.ctl.send(m).await
    }

    /// Next control message; `None` when the peer closed cleanly.
    pub async fn recv(&self) -> Result<Option<Message>, NetError> {
        self.ctl.recv().await
    }

    pub async fn send_frame(&self, f: &VideoFrame) -> Result<(), NetError> {
        let mut s = self.conn.open_uni().await.map_err(conn_err)?;
        s.write_all(&encode_frame(f)).await.map_err(write_err)?;
        s.finish().map_err(|e| NetError::Closed(e.to_string()))?;
        Ok(())
    }

    /// Next video frame; `None` when the peer closed cleanly.
    /// Cancel-safe: a partly received frame is kept for the next call.
    pub async fn recv_frame(&self) -> Result<Option<VideoFrame>, NetError> {
        let mut cur = self.frame.lock().await;
        loop {
            if cur.is_none() {
                match self.conn.accept_uni().await {
                    Ok(s) => *cur = Some((s, Vec::new())),
                    Err(e) => return clean_or_err(e),
                }
            }
            let (stream, buf) = cur.as_mut().expect("set above");
            let mut chunk = [0u8; 64 * 1024];
            match stream.read(&mut chunk).await {
                Ok(Some(n)) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if buf.len() > MAX_MESSAGE_LEN {
                        *cur = None;
                        return Err(ProtoError::TooLarge(MAX_MESSAGE_LEN + 1).into());
                    }
                }
                Ok(None) => {
                    let (_, bytes) = cur.take().expect("set above");
                    return Ok(Some(decode_frame(&bytes)?));
                }
                Err(quinn::ReadError::ConnectionLost(e)) => return clean_or_err(e),
                Err(e) => {
                    *cur = None;
                    return Err(NetError::Closed(e.to_string()));
                }
            }
        }
    }

    /// Closes the session and waits (at most 1 s each) until control messages
    /// already sent have been received and the peer has been told, so it sees
    /// them and a clean end even if this process exits right after.
    pub async fn shutdown(&self, reason: &str) {
        let wait = std::time::Duration::from_secs(1);
        // Closing the connection drops unsent stream data: finish the control
        // stream first and wait until the peer acknowledged all of it.
        self.ctl.finish(wait).await;
        self.close(reason);
        if self.endpoint.open_connections() <= 1 {
            // Only this session uses the socket: wait until the close was sent.
            let _ = tokio::time::timeout(wait, self.endpoint.wait_idle()).await;
        } else {
            // The signal link shares the socket and keeps it open, so the
            // endpoint never goes idle: give the close a moment to go out.
            tokio::time::sleep(CLOSE_GRACE).await;
        }
    }

    pub fn close(&self, reason: &str) {
        self.conn.close(0u32.into(), reason.as_bytes());
    }
}

/// How long `shutdown` lets the close go out when the socket stays open.
const CLOSE_GRACE: std::time::Duration = std::time::Duration::from_millis(100);

/// A peer that called `close` ended the session on purpose: report `None`.
pub(crate) fn clean_or_err<T>(e: quinn::ConnectionError) -> Result<Option<T>, NetError> {
    match e {
        quinn::ConnectionError::ApplicationClosed(_) | quinn::ConnectionError::LocallyClosed => Ok(None),
        other => Err(conn_err(other)),
    }
}

pub(crate) fn conn_err(e: quinn::ConnectionError) -> NetError {
    match e {
        quinn::ConnectionError::TimedOut => NetError::Timeout,
        other => NetError::Closed(other.to_string()),
    }
}

pub(crate) fn write_err(e: quinn::WriteError) -> NetError {
    match e {
        quinn::WriteError::ConnectionLost(c) => conn_err(c),
        other => NetError::Closed(other.to_string()),
    }
}
