//! QUIC through TCP: when UDP is blocked, an app reaches the server over one
//! TLS 1.3 connection (server certificate pinned, ALPN `featherdesk-tcp/1`).
//! Inside it, every QUIC datagram is one length-prefixed frame. The first
//! frame says what the tunnel is for (`TunnelOpen`). `TunnelSocket` turns a
//! tunnel into a socket a quinn endpoint can run on, so the signal link and
//! sessions work over it unchanged.

use std::fmt;
use std::io::{self, IoSliceMut};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use featherdesk_proto::{TunnelOpen, split_frame, tunnel_frame};
use quinn::udp::{RecvMeta, Transmit};
use quinn::{AsyncUdpSocket, UdpPoller};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

use crate::{Fingerprint, Identity, NetError, other, provider, verify};

/// ALPN of a TCP tunnel to the server.
pub const TCP_ALPN: &[u8] = b"featherdesk-tcp/1";
/// How long an app tries the server over UDP before it falls back to TCP.
pub const UDP_WAIT: Duration = Duration::from_secs(3);
/// How long a TCP tunnel has to connect, finish TLS and send its first frame.
pub const TUNNEL_WAIT: Duration = Duration::from_secs(5);
/// Datagrams waiting to go out; more are dropped, as on a full UDP path.
const OUT_QUEUE: usize = 64;
/// Datagrams received and not yet taken by the endpoint.
const IN_QUEUE: usize = 64;
/// A tunnel's TCP send buffer. Uncapped, the kernel lets it grow to
/// megabytes on a slow path, and video would lag by seconds before a
/// datagram is ever dropped; this keeps it to a fraction of a second.
const SEND_BUFFER: usize = 128 * 1024;

/// Caps `tcp`'s send buffer at `SEND_BUFFER` (best effort).
fn cap_send_buffer(tcp: &TcpStream) {
    if let Err(e) = socket2::SockRef::from(tcp).set_send_buffer_size(SEND_BUFFER) {
        log::debug!("tunnel: cannot cap the send buffer: {e}");
    }
}

trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}
type BoxIo = Box<dyn Io>;

/// The receiving half of a tunnel.
pub struct TunnelRead {
    r: ReadHalf<BoxIo>,
    buf: Vec<u8>,
}

/// The sending half of a tunnel.
pub struct TunnelWrite {
    w: WriteHalf<BoxIo>,
}

fn halves<S: AsyncRead + AsyncWrite + Send + Unpin + 'static>(s: S) -> (TunnelRead, TunnelWrite) {
    let (r, w) = tokio::io::split(Box::new(s) as BoxIo);
    (TunnelRead { r, buf: Vec::new() }, TunnelWrite { w })
}

impl TunnelRead {
    /// The next datagram; `None` when the other side closed cleanly.
    pub async fn recv(&mut self) -> Result<Option<Vec<u8>>, NetError> {
        loop {
            if let Some((d, used)) = split_frame(&self.buf) {
                let d = d.to_vec();
                self.buf.drain(..used);
                return Ok(Some(d));
            }
            let mut chunk = [0u8; 16 * 1024];
            let n = self.r.read(&mut chunk).await.map_err(|e| NetError::Closed(e.to_string()))?;
            if n == 0 {
                return if self.buf.is_empty() { Ok(None) } else { Err(NetError::Closed("tunnel ended mid-frame".into())) };
            }
            self.buf.extend_from_slice(&chunk[..n]);
        }
    }
}

impl TunnelWrite {
    /// Sends one datagram and flushes it.
    pub async fn send(&mut self, d: &[u8]) -> Result<(), NetError> {
        self.feed(d).await?;
        self.flush().await
    }

    async fn feed(&mut self, d: &[u8]) -> Result<(), NetError> {
        self.w.write_all(&tunnel_frame(d)).await.map_err(|e| NetError::Closed(e.to_string()))
    }

    async fn flush(&mut self) -> Result<(), NetError> {
        self.w.flush().await.map_err(|e| NetError::Closed(e.to_string()))
    }

    async fn close(&mut self) {
        let _ = self.w.shutdown().await;
    }
}

/// The server side: TLS with the server's certificate, then the first frame.
pub struct TunnelAcceptor {
    tls: tokio_rustls::TlsAcceptor,
}

impl TunnelAcceptor {
    pub fn new(id: &Identity) -> Result<TunnelAcceptor, NetError> {
        let cert = CertificateDer::from(id.cert_der.clone());
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(id.key_der.clone()));
        let mut cfg = rustls::ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(other)?
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .map_err(other)?;
        cfg.alpn_protocols = vec![TCP_ALPN.to_vec()];
        Ok(TunnelAcceptor { tls: tokio_rustls::TlsAcceptor::from(Arc::new(cfg)) })
    }

    /// TLS handshake and the first frame, within `TUNNEL_WAIT`.
    pub async fn accept(&self, tcp: TcpStream) -> Result<(TunnelOpen, TunnelRead, TunnelWrite), NetError> {
        let _ = tcp.set_nodelay(true);
        cap_send_buffer(&tcp);
        let done = async {
            let tls = self.tls.accept(tcp).await.map_err(other)?;
            if tls.get_ref().1.alpn_protocol() != Some(TCP_ALPN) {
                return Err(NetError::Other("not a featherdesk tunnel".into()));
            }
            let (mut r, w) = halves(tls);
            let first = r.recv().await?.ok_or_else(|| NetError::Closed("closed before its first frame".into()))?;
            let open: TunnelOpen = postcard::from_bytes(&first).map_err(other)?;
            Ok((open, r, w))
        };
        tokio::time::timeout(TUNNEL_WAIT, done).await.map_err(|_| NetError::Timeout)?
    }
}

/// The app side: a tunnel to `server` (pinned to `fp`) for `open`.
pub async fn tunnel_connect(server: SocketAddr, fp: Fingerprint, open: TunnelOpen) -> Result<(TunnelRead, TunnelWrite), NetError> {
    let (r, w, _) = tokio::time::timeout(TUNNEL_WAIT, connect(server, fp, open)).await.map_err(|_| NetError::Timeout)??;
    Ok((r, w))
}

pub(crate) async fn connect(server: SocketAddr, fp: Fingerprint, open: TunnelOpen) -> Result<(TunnelRead, TunnelWrite, SocketAddr), NetError> {
    let tcp = TcpStream::connect(server).await.map_err(other)?;
    let _ = tcp.set_nodelay(true);
    cap_send_buffer(&tcp);
    let local = tcp.local_addr().map_err(other)?;
    let verifier = Arc::new(verify::PinnedVerifier::new(fp, provider()));
    let mismatched = verifier.mismatched.clone();
    let mut cfg = rustls::ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(other)?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    cfg.alpn_protocols = vec![TCP_ALPN.to_vec()];
    let name = ServerName::try_from("featherdesk").expect("a valid name");
    let tls = match tokio_rustls::TlsConnector::from(Arc::new(cfg)).connect(name, tcp).await {
        Ok(t) => t,
        Err(_) if mismatched.load(std::sync::atomic::Ordering::SeqCst) => return Err(NetError::FingerprintMismatch),
        Err(e) => return Err(other(e)),
    };
    let (r, mut w) = halves(tls);
    w.send(&postcard::to_allocvec(&open).map_err(other)?).await?;
    Ok((r, w, local))
}

/// A "UDP socket" for quinn whose datagrams go through a tunnel. Every
/// datagram goes to, and comes from, `remote` (the server).
pub(crate) struct TunnelSocket {
    out: mpsc::Sender<Vec<u8>>,
    inc: std::sync::Mutex<mpsc::Receiver<Vec<u8>>>,
    local: SocketAddr,
    remote: SocketAddr,
}

impl fmt::Debug for TunnelSocket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "TunnelSocket({} -> {})", self.local, self.remote)
    }
}

impl TunnelSocket {
    /// Starts the two pumps between the tunnel and the socket's queues. The
    /// receiver fires when the tunnel ends (either pump stops).
    pub(crate) fn spawn(mut r: TunnelRead, mut w: TunnelWrite, local: SocketAddr, remote: SocketAddr) -> (Arc<TunnelSocket>, tokio::sync::oneshot::Receiver<()>) {
        let (out, mut out_rx) = mpsc::channel::<Vec<u8>>(OUT_QUEUE);
        let (in_tx, inc) = mpsc::channel::<Vec<u8>>(IN_QUEUE);
        let (ended_tx, ended) = tokio::sync::oneshot::channel::<()>();
        let ended_tx = Arc::new(std::sync::Mutex::new(Some(ended_tx)));
        let end = move || {
            if let Some(tx) = ended_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
        };
        let end2 = end.clone();
        tokio::spawn(async move {
            let _ended = Guard(Some(end2));
            while let Some(d) = out_rx.recv().await {
                if w.feed(&d).await.is_err() {
                    return;
                }
                // Whatever else is queued goes in the same flush.
                while let Ok(d) = out_rx.try_recv() {
                    if w.feed(&d).await.is_err() {
                        return;
                    }
                }
                if w.flush().await.is_err() {
                    return;
                }
            }
            // The endpoint is gone: tell the other side.
            w.close().await;
        });
        tokio::spawn(async move {
            let _ended = Guard(Some(end));
            loop {
                tokio::select! {
                    d = r.recv() => match d {
                        Ok(Some(d)) => if in_tx.send(d).await.is_err() { return },
                        _ => return,
                    },
                    _ = in_tx.closed() => return,
                }
            }
        });
        (Arc::new(TunnelSocket { out, inc: std::sync::Mutex::new(inc), local, remote }), ended)
    }
}

/// Runs its function when dropped, however the task ends.
struct Guard<F: FnOnce()>(Option<F>);

impl<F: FnOnce()> Drop for Guard<F> {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            f();
        }
    }
}

/// Always writable: a full queue drops datagrams instead of waiting.
#[derive(Debug)]
struct Writable;

impl UdpPoller for Writable {
    fn poll_writable(self: Pin<&mut Self>, _cx: &mut Context) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

impl AsyncUdpSocket for TunnelSocket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        Box::pin(Writable)
    }

    fn try_send(&self, transmit: &Transmit) -> io::Result<()> {
        // Full or closed: the datagram is lost, as on a congested UDP path,
        // and QUIC's congestion control slows down. Never wait on TCP.
        let _ = self.out.try_send(transmit.contents.to_vec());
        Ok(())
    }

    fn poll_recv(&self, cx: &mut Context, bufs: &mut [IoSliceMut<'_>], meta: &mut [RecvMeta]) -> Poll<io::Result<usize>> {
        let mut inc = self.inc.lock().unwrap();
        match inc.poll_recv(cx) {
            Poll::Ready(Some(d)) => {
                let len = d.len().min(bufs[0].len());
                bufs[0][..len].copy_from_slice(&d[..len]);
                meta[0] = RecvMeta { addr: self.remote, len, stride: len, ecn: None, dst_ip: None };
                Poll::Ready(Ok(1))
            }
            // The tunnel ended: nothing more arrives; QUIC times out.
            Poll::Ready(None) | Poll::Pending => Poll::Pending,
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.local)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "current_thread")]
    async fn send_buffer_is_capped() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tcp = TcpStream::connect(l.local_addr().unwrap()).await.unwrap();
        cap_send_buffer(&tcp);
        let n = socket2::SockRef::from(&tcp).send_buffer_size().unwrap();
        // Linux reports twice what was set.
        assert!((SEND_BUFFER..=2 * SEND_BUFFER).contains(&n), "{n}");
    }
    use std::future::poll_fn;
    use std::time::Instant;

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    fn transmit(contents: &[u8]) -> Transmit<'_> {
        Transmit { destination: addr("10.0.0.1:1"), ecn: None, contents, segment_size: None, src_ip: None }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn full_queue_drops_instead_of_blocking() {
        // The far end is never read: the pipe fills after ~1 KB.
        let (near, _far) = tokio::io::duplex(1024);
        let (r, w) = halves(near);
        let (s, _ended) = TunnelSocket::spawn(r, w, addr("127.0.0.1:1"), addr("127.0.0.1:2"));
        let d = vec![7u8; 1200];
        let start = Instant::now();
        for _ in 0..1000 {
            assert!(s.try_send(&transmit(&d)).is_ok());
            tokio::task::yield_now().await;
        }
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn received_datagram_reports_server_address() {
        let (near, far) = tokio::io::duplex(64 * 1024);
        let (r, w) = halves(near);
        let server = addr("192.0.2.9:443");
        let (s, _ended) = TunnelSocket::spawn(r, w, addr("127.0.0.1:1"), server);
        let (_fr, mut fw) = halves(far);
        fw.send(b"quic").await.unwrap();
        let mut buf = [0u8; 64];
        let mut meta = [RecvMeta { addr: addr("0.0.0.0:0"), len: 0, stride: 0, ecn: None, dst_ip: None }];
        let n = poll_fn(|cx| s.poll_recv(cx, &mut [IoSliceMut::new(&mut buf)], &mut meta)).await.unwrap();
        assert_eq!(n, 1);
        assert_eq!(meta[0].addr, server);
        assert_eq!(&buf[..meta[0].len], b"quic");
    }
}
