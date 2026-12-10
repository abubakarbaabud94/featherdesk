use featherdesk_proto::{MAX_MESSAGE_LEN, Message, PROTOCOL_VERSION, ProtoError, VideoFrame, decode_frame, encode_frame};
use iroh::EndpointId;
use iroh::endpoint::{Connection, ConnectionError, ReadError, RecvStream, SendStream, WriteError};
use tokio::sync::Mutex;

use crate::NetError;
use crate::framed::Framed;

/// How a session currently travels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Path {
    Direct,
    Relay,
}

/// One encrypted connection between a client and a controller: a control
/// bi-stream for `Message`s plus one uni-stream per video frame.
pub struct Session {
    conn: Connection,
    ctl: Framed,
    /// The video frame being received; kept across cancelled `recv_frame` calls.
    frame: Mutex<Option<(RecvStream, Vec<u8>)>>,
}

impl Session {
    /// Controller side: opens the control stream and speaks first.
    pub(crate) async fn open(conn: Connection) -> Result<Session, NetError> {
        let (send, recv) = conn.open_bi().await.map_err(conn_err)?;
        let s = Session::new(conn, send, recv);
        s.send(&Message::Hello { version: PROTOCOL_VERSION }).await?;
        s.expect_hello().await?;
        Ok(s)
    }

    /// Client side: accepts the control stream and answers.
    pub(crate) async fn accept(conn: Connection) -> Result<Session, NetError> {
        let (send, recv) = conn.accept_bi().await.map_err(conn_err)?;
        let s = Session::new(conn, send, recv);
        s.expect_hello().await?;
        s.send(&Message::Hello { version: PROTOCOL_VERSION }).await?;
        Ok(s)
    }

    fn new(conn: Connection, send: SendStream, recv: RecvStream) -> Session {
        Session { conn, ctl: Framed::new(send, recv), frame: Mutex::new(None) }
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

    /// The peer's iroh ID.
    pub fn remote_id(&self) -> EndpointId {
        self.conn.remote_id()
    }

    /// Direct or through a relay, right now.
    pub fn path(&self) -> Path {
        let paths = self.conn.paths();
        match paths.iter().find(|p| p.is_selected()) {
            Some(p) if p.is_ip() => Path::Direct,
            _ => Path::Relay,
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
                Err(ReadError::ConnectionLost(e)) => return clean_or_err(e),
                Err(e) => {
                    *cur = None;
                    return Err(NetError::Closed(e.to_string()));
                }
            }
        }
    }

    /// Closes the session after control messages already sent have been
    /// received (at most 1 s), and gives the close a moment to go out, so
    /// the peer sees them and a clean end even if this process exits right after.
    pub async fn shutdown(&self, reason: &str) {
        // Closing the connection drops unsent stream data: finish the control
        // stream first and wait until the peer acknowledged all of it.
        self.ctl.finish(std::time::Duration::from_secs(1)).await;
        self.close(reason);
        tokio::time::sleep(CLOSE_GRACE).await;
    }

    pub fn close(&self, reason: &str) {
        self.conn.close(0u32.into(), reason.as_bytes());
    }
}

/// How long `shutdown` lets the close go out.
pub(crate) const CLOSE_GRACE: std::time::Duration = std::time::Duration::from_millis(100);

/// A peer that called `close` ended the session on purpose: report `None`.
pub(crate) fn clean_or_err<T>(e: ConnectionError) -> Result<Option<T>, NetError> {
    match e {
        ConnectionError::ApplicationClosed(_) | ConnectionError::LocallyClosed => Ok(None),
        other => Err(conn_err(other)),
    }
}

pub(crate) fn conn_err(e: ConnectionError) -> NetError {
    match e {
        ConnectionError::TimedOut => NetError::Timeout,
        other => NetError::Closed(other.to_string()),
    }
}

pub(crate) fn write_err(e: WriteError) -> NetError {
    match e {
        WriteError::ConnectionLost(c) => conn_err(c),
        other => NetError::Closed(other.to_string()),
    }
}
