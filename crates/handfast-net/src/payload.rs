//! The payload byte mover.
//!
//! A share payload is a separate TLS session with the same long-term device
//! certificate as the control link. The sender listens on the first free port
//! from 1739 through 1764 and is the TLS server; the receiver dials the
//! control link's peer address at the offered port and is the TLS client. Both
//! sides compare the peer certificate DER exactly with the certificate the
//! control link authenticated. There is no application framing: the sender
//! writes raw bytes and closes, and the receiver reads until EOF.
//!
//! [`PayloadService::prepare_send`] reserves a port and holds the source before
//! the caller sends the packet, so the advertised port is the bound port.
//! [`PayloadService::connect`] holds a raw TCP connection for a queued file and
//! [`PayloadService::receive_pending`] starts the TLS handshake when the
//! previous file finishes.

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::Poll;
use std::time::{Duration, Instant};

use handfast_proto::{DeviceId, PayloadOffer, PayloadSize};
use rustls::pki_types::ServerName;
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt,
};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore};
use tokio::time::timeout;
use tokio_rustls::{TlsAcceptor, TlsConnector, TlsStream};

use crate::error::TlsError;
use crate::identity::{PeerCertificate, TlsIdentity};
use crate::link::{bind_tcp_in_range, bind_tcp_in_range_on, peer_certificate_der};
use crate::tls::{client_config, server_config};

/// The authenticated peer for one payload transfer.
///
/// The certificate is the one the control link authenticated. The payload TLS
/// session must present exactly this DER certificate.
#[derive(Debug, Clone)]
pub struct PayloadPeer {
    /// Authenticated device ID, used for logging.
    pub device_id: DeviceId,
    /// Authenticated control link address. The payload dials this IP at the
    /// offered port; the address is routing, not authentication.
    pub address: SocketAddr,
    /// Certificate the control link authenticated for this peer.
    pub certificate: PeerCertificate,
}

/// Timeouts, caps and pool sizes for the payload service.
#[derive(Debug, Clone)]
pub struct PayloadLimits {
    /// TCP connect deadline for a payload dial.
    pub connect_timeout: Duration,
    /// TLS handshake deadline. Inside Android's 10 s payload timeout.
    pub handshake_timeout: Duration,
    /// Accept deadline for a sender, measured from bind.
    pub accept_timeout: Duration,
    /// Per-read and per-write deadline. Inside Android's 10 s payload timeout.
    pub io_timeout: Duration,
    /// Maximum accepted connections per sender before a failed handshake is
    /// reported.
    pub max_attempts: usize,
    /// Absolute byte cap, including accepted extra bytes.
    pub max_size: u64,
    /// Extra bytes accepted beyond the declared size.
    pub max_extra: u64,
    /// Stream buffer size.
    pub buffer_size: usize,
    /// Maximum concurrent active transfers.
    pub max_active: usize,
    /// Maximum eager raw TCP connections held for queued files.
    pub max_pending_connects: usize,
    /// Lowest payload port a sender binds and a receiver accepts.
    pub port_min: u16,
    /// Highest payload port a sender binds and a receiver accepts.
    pub port_max: u16,
}

impl Default for PayloadLimits {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(5),
            handshake_timeout: Duration::from_secs(8),
            accept_timeout: Duration::from_secs(30),
            io_timeout: Duration::from_secs(8),
            max_attempts: 3,
            max_size: 2 * 1024 * 1024 * 1024,
            max_extra: 64 * 1024 * 1024,
            buffer_size: 64 * 1024,
            max_active: 8,
            max_pending_connects: 8,
            port_min: handfast_proto::PAYLOAD_PORT_MIN,
            port_max: handfast_proto::PAYLOAD_PORT_MAX,
        }
    }
}

impl PayloadLimits {
    /// Configure an explicit inclusive payload port range (`port_min..=port_max`).
    #[must_use]
    pub const fn with_port_range(mut self, port_min: u16, port_max: u16) -> Self {
        self.port_min = port_min;
        self.port_max = port_max;
        self
    }

    /// Use OS-assigned ephemeral payload ports (`0..=0`) and accept any
    /// non-zero offered port, eliminating `1739..=1764` port contention across
    /// parallel test binaries.
    #[must_use]
    pub const fn with_ephemeral_ports(mut self) -> Self {
        self.port_min = 0;
        self.port_max = 0;
        self
    }

    fn allows_port(&self, port: u16) -> bool {
        if self.port_min == 0 && self.port_max == 0 {
            port != 0
        } else {
            (self.port_min..=self.port_max).contains(&port)
        }
    }
}

/// The bytes one sender writes, or one receiver reads.
pub struct PayloadSource {
    /// Declared size, or `None` when the length is unknown.
    pub size: Option<u64>,
    /// Byte source. A known size is checked against the bytes read.
    pub reader: Box<dyn AsyncRead + Send + Unpin>,
}

/// The bytes one transfer moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferOutcome {
    /// Total bytes written to the sink, including extra bytes.
    pub bytes: u64,
    /// Bytes received beyond the declared size. Always 0 for a sender.
    pub extra_bytes: u64,
}

/// Errors from the payload service.
#[derive(Debug, thiserror::Error)]
pub enum PayloadError {
    /// No payload port in the configured range is free.
    #[error("no payload port available")]
    NoPort,
    /// The offered port is outside the configured payload range.
    #[error("payload port {0} is outside 1739-1764")]
    PortOutOfRange(u16),
    /// The payload certificate is not the certificate the control link
    /// authenticated.
    #[error("payload peer certificate mismatch")]
    PeerCertificate,
    /// Fewer bytes arrived than the declared size.
    #[error("payload size mismatch: expected {expected}, got {got}")]
    SizeMismatch {
        /// Declared size.
        expected: u64,
        /// Bytes actually read.
        got: u64,
    },
    /// The payload exceeds the byte cap.
    #[error("payload exceeds the {0} byte cap")]
    TooLarge(u64),
    /// A phase did not finish in time.
    #[error("payload timeout: {0}")]
    Timeout(&'static str),
    /// TLS configuration or certificate extraction failed.
    #[error("payload tls: {0}")]
    Tls(#[from] TlsError),
    /// Socket or stream IO failed.
    #[error("payload io: {0}")]
    Io(#[from] std::io::Error),
}

/// Default streaming slab when `PayloadLimits::buffer_size` uses the 64 KiB
/// baseline: 256 KiB stays hot in L2 cache between source reads and rustls
/// AES-GCM encryption while batching 16 TLS records per burst.
const DEFAULT_BASELINE_BUFFER: usize = 64 * 1024;
const STREAM_FAST_BUFFER: usize = 256 * 1024;
/// rustls internal send/receive plaintext & ciphertext buffer limit for bulk
/// payload streams (up from rustls's 64 KiB default).
const TLS_PAYLOAD_BUFFER_LIMIT: usize = 512 * 1024;
const MAX_POOLED_BUFFERS: usize = 16;

#[inline]
fn effective_io_buffer_len(configured: usize) -> usize {
    if configured == DEFAULT_BASELINE_BUFFER {
        STREAM_FAST_BUFFER
    } else {
        configured.max(1)
    }
}

fn configure_payload_socket(tcp: &TcpStream) -> std::io::Result<()> {
    tcp.set_nodelay(true)?;
    // On Linux and Windows, explicitly setting SO_SNDBUF/SO_RCVBUF disables
    // kernel TCP auto-tuning / Winsock Dynamic Send Buffering. Only raise the
    // small default buffers on macOS.
    #[cfg(target_os = "macos")]
    {
        let sock = socket2::SockRef::from(tcp);
        let _ = sock.set_send_buffer_size(1024 * 1024);
        let _ = sock.set_recv_buffer_size(1024 * 1024);
    }
    Ok(())
}

#[inline]
fn configure_payload_tls(stream: &mut TlsStream<TcpStream>) {
    match stream {
        TlsStream::Client(s) => s
            .get_mut()
            .1
            .set_buffer_limit(Some(TLS_PAYLOAD_BUFFER_LIMIT)),
        TlsStream::Server(s) => s
            .get_mut()
            .1
            .set_buffer_limit(Some(TLS_PAYLOAD_BUFFER_LIMIT)),
    }
}

#[derive(Default)]
struct IoBufferPool {
    slabs: std::sync::Mutex<Vec<Vec<u8>>>,
}

impl IoBufferPool {
    fn checkout(&self, len: usize) -> PooledBuffer<'_> {
        let buf = if let Ok(mut guard) = self.slabs.lock() {
            if let Some(mut buf) = guard.pop() {
                if buf.len() != len {
                    buf.resize(len, 0);
                }
                Some(buf)
            } else {
                None
            }
        } else {
            None
        }
        .unwrap_or_else(|| vec![0u8; len]);
        PooledBuffer { pool: self, buf }
    }

    fn recycle(&self, buf: Vec<u8>) {
        if buf.is_empty() || buf.capacity() > STREAM_FAST_BUFFER * 2 {
            return;
        }
        if let Ok(mut guard) = self.slabs.lock() {
            if guard.len() < MAX_POOLED_BUFFERS {
                guard.push(buf);
            }
        }
    }
}

/// RAII checkout guard that returns its 256 KiB I/O slab to [`IoBufferPool`]
/// even when a transfer future is cancelled (dropped mid-`.await`).
struct PooledBuffer<'a> {
    pool: &'a IoBufferPool,
    buf: Vec<u8>,
}

impl std::ops::Deref for PooledBuffer<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.buf
    }
}

impl std::ops::DerefMut for PooledBuffer<'_> {
    fn deref_mut(&mut self) -> &mut [u8] {
        &mut self.buf
    }
}

impl Drop for PooledBuffer<'_> {
    fn drop(&mut self) {
        self.pool.recycle(std::mem::take(&mut self.buf));
    }
}

/// Poll `fut` to completion, arming the single reusable `sleep` timer ONLY
/// when `fut` actually returns [`Poll::Pending`].
async fn await_with_sleep<F, T>(
    mut sleep: Pin<&mut tokio::time::Sleep>,
    duration: Duration,
    fut: F,
) -> std::result::Result<T, ()>
where
    F: std::future::Future<Output = T>,
{
    let mut pinned = std::pin::pin!(fut);
    let mut armed = false;
    std::future::poll_fn(|cx| {
        if let Poll::Ready(val) = pinned.as_mut().poll(cx) {
            return Poll::Ready(Ok(val));
        }
        if !armed {
            sleep.as_mut().reset(tokio::time::Instant::now() + duration);
            armed = true;
        }
        if sleep.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(()));
        }
        Poll::Pending
    })
    .await
}

/// The payload byte mover.
///
/// One service is shared by every session. It holds the daemon's long-term TLS
/// identity, the limits, and the active-transfer and pending-connect pools.
pub struct PayloadService {
    tls: Arc<TlsIdentity>,
    limits: PayloadLimits,
    active: Arc<Semaphore>,
    pending: Arc<Semaphore>,
    buffers: Arc<IoBufferPool>,
}

impl PayloadService {
    /// Build a service over the daemon's TLS identity.
    ///
    /// The identity is the control link's identity; the payload never generates
    /// a second certificate.
    #[must_use]
    pub fn new(tls: Arc<TlsIdentity>, limits: PayloadLimits) -> Self {
        Self {
            active: Arc::new(Semaphore::new(limits.max_active)),
            pending: Arc::new(Semaphore::new(limits.max_pending_connects)),
            buffers: Arc::new(IoBufferPool::default()),
            tls,
            limits,
        }
    }

    /// Reserve a payload port and hold the source.
    ///
    /// The caller puts [`PreparedSend::port`] in the packet, sends the packet,
    /// then calls [`PreparedSend::start`]. The accept deadline is measured from
    /// bind, not from `start`. Dropping the prepared send closes the listener
    /// and releases the active-transfer permit.
    ///
    /// # Errors
    ///
    /// Fails when the active-transfer pool stays full for the accept deadline,
    /// or when every port in the configured range is taken.
    pub async fn prepare_send(
        &self,
        peer: PayloadPeer,
        source: PayloadSource,
    ) -> Result<PreparedSend, PayloadError> {
        let permit = acquire_permit(
            &self.active,
            self.limits.accept_timeout,
            "payload active pool",
        )
        .await?;
        let listener = if self.limits.port_min == 0 && self.limits.port_max == 0 {
            bind_tcp_in_range_on(std::net::Ipv4Addr::LOCALHOST, 0, 0)
        } else {
            bind_tcp_in_range(self.limits.port_min, self.limits.port_max)
        }
        .map_err(|_| PayloadError::NoPort)?;
        let port = listener.local_addr()?.port();
        tracing::debug!(peer = %peer.device_id, port, "payload listener bound");
        Ok(PreparedSend {
            listener,
            source,
            peer,
            tls: Arc::clone(&self.tls),
            limits: self.limits.clone(),
            buffers: Arc::clone(&self.buffers),
            port,
            bound_at: Instant::now(),
            _permit: permit,
        })
    }

    /// Dial the peer's payload port and hold the raw TCP connection.
    ///
    /// The TLS handshake is deferred until [`Self::receive_pending`], so a
    /// queued file can connect before the previous file finishes. The
    /// pending-connect permit is held by the returned value.
    ///
    /// # Errors
    ///
    /// Fails when the offered port is outside the configured payload range,
    /// when the pending-connect pool stays full for the connect deadline, or
    /// when the dial fails or times out.
    pub async fn connect(
        &self,
        peer: PayloadPeer,
        offer: PayloadOffer,
    ) -> Result<PendingPayload, PayloadError> {
        if !self.limits.allows_port(offer.port) {
            return Err(PayloadError::PortOutOfRange(offer.port));
        }
        let permit = acquire_permit(
            &self.pending,
            self.limits.connect_timeout,
            "payload pending pool",
        )
        .await?;
        let address = SocketAddr::new(peer.address.ip(), offer.port);
        tracing::debug!(peer = %peer.device_id, %address, "payload dial");
        let tcp = timeout(self.limits.connect_timeout, TcpStream::connect(address))
            .await
            .map_err(|_| PayloadError::Timeout("payload connect"))??;
        configure_payload_socket(&tcp)?;
        Ok(PendingPayload {
            tcp,
            peer,
            offer,
            connected_at: Instant::now(),
            _permit: permit,
        })
    }

    /// Run the TLS client handshake on a held connection and stream into
    /// `sink`.
    ///
    /// The pending-connect permit is released before the active-transfer
    /// permit is acquired. Progress is one update per 500 ms or 4 MiB, plus the
    /// final byte count, which waits up to 100 ms for channel room. A full
    /// channel drops a per-chunk update, not the transfer.
    ///
    /// # Errors
    ///
    /// Fails on a certificate mismatch, a handshake or read timeout, a sink
    /// write error, a short payload, or a payload beyond the byte cap.
    pub async fn receive_pending(
        &self,
        pending: PendingPayload,
        sink: &mut (dyn AsyncWrite + Unpin + Send),
        progress: Option<mpsc::Sender<u64>>,
    ) -> Result<TransferOutcome, PayloadError> {
        let PendingPayload {
            tcp,
            peer,
            offer,
            connected_at,
            _permit,
        } = pending;
        drop(_permit);
        tracing::debug!(
            held = ?connected_at.elapsed(),
            "payload tls handshake starts"
        );
        let _active = acquire_permit(
            &self.active,
            self.limits.handshake_timeout,
            "payload active pool",
        )
        .await?;
        let connector = TlsConnector::from(client_config(&self.tls)?);
        let server_name = ServerName::IpAddress(peer.address.ip().into());
        let stream = timeout(
            self.limits.handshake_timeout,
            connector.connect(server_name, tcp),
        )
        .await
        .map_err(|_| PayloadError::Timeout("payload handshake"))??;
        let mut stream: TlsStream<TcpStream> = stream.into();
        configure_payload_tls(&mut stream);
        let certificate = peer_certificate_der(&stream)?;
        if certificate != peer.certificate.der() {
            return Err(PayloadError::PeerCertificate);
        }
        let outcome =
            read_payload(&mut stream, sink, offer, &self.limits, progress.as_ref()).await?;
        tracing::debug!(
            peer = %peer.device_id,
            bytes = outcome.bytes,
            extra = outcome.extra_bytes,
            "payload received"
        );
        Ok(outcome)
    }

    /// Connect and receive in one call.
    ///
    /// # Errors
    ///
    /// Fails with every error of [`Self::connect`] and
    /// [`Self::receive_pending`].
    pub async fn receive(
        &self,
        peer: PayloadPeer,
        offer: PayloadOffer,
        sink: &mut (dyn AsyncWrite + Unpin + Send),
        progress: Option<mpsc::Sender<u64>>,
    ) -> Result<TransferOutcome, PayloadError> {
        let pending = self.connect(peer, offer).await?;
        self.receive_pending(pending, sink, progress).await
    }
}

/// A bound payload listener and the source it will send.
///
/// Dropping this value before [`Self::start`] closes the listener and releases
/// the active-transfer permit.
pub struct PreparedSend {
    listener: TcpListener,
    source: PayloadSource,
    peer: PayloadPeer,
    tls: Arc<TlsIdentity>,
    limits: PayloadLimits,
    buffers: Arc<IoBufferPool>,
    port: u16,
    bound_at: Instant,
    _permit: OwnedSemaphorePermit,
}

impl std::fmt::Debug for PreparedSend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedSend")
            .field("peer", &self.peer.device_id)
            .field("port", &self.port)
            .field("bound_at", &self.bound_at)
            .finish_non_exhaustive()
    }
}

impl PreparedSend {
    /// The bound port to put in `payloadTransferInfo.port`.
    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Accept one authenticated receiver and stream the source.
    ///
    /// The accept deadline is the bind time plus
    /// [`PayloadLimits::accept_timeout`]. A failed handshake is discarded and
    /// retried until the deadline or the attempt limit. A source whose byte
    /// count does not match its declared size fails with
    /// [`PayloadError::SizeMismatch`]. Progress is one update per 500 ms or
    /// 4 MiB, plus the final byte count, which waits up to 100 ms for channel
    /// room. A full channel drops a per-chunk update, not the transfer.
    ///
    /// # Errors
    ///
    /// Fails when the bind-time deadline has expired, no receiver connects in
    /// time, every handshake attempt fails, the peer certificate does not
    /// match, or the source cannot be read or written.
    pub async fn start(
        mut self,
        progress: Option<mpsc::Sender<u64>>,
    ) -> Result<TransferOutcome, PayloadError> {
        let deadline = self.bound_at + self.limits.accept_timeout;
        let acceptor = TlsAcceptor::from(server_config(&self.tls)?);
        let mut last_error = None;
        for _ in 0..self.limits.max_attempts {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(PayloadError::Timeout("payload accept"));
            }
            let accepted = timeout(remaining, self.listener.accept()).await;
            let (tcp, _) = match accepted {
                Err(_) => return Err(PayloadError::Timeout("payload accept")),
                Ok(Err(error)) => return Err(PayloadError::Io(error)),
                Ok(Ok(accepted)) => accepted,
            };
            match self.handshake(tcp, &acceptor).await {
                Ok(stream) => return self.send_source(stream, progress).await,
                Err(error) => {
                    tracing::debug!(%error, "payload attempt failed");
                    last_error = Some(error);
                }
            }
        }
        Err(last_error.unwrap_or(PayloadError::Timeout("payload accept")))
    }

    async fn handshake(
        &mut self,
        tcp: TcpStream,
        acceptor: &TlsAcceptor,
    ) -> Result<TlsStream<TcpStream>, PayloadError> {
        configure_payload_socket(&tcp)?;
        let stream = timeout(self.limits.handshake_timeout, acceptor.accept(tcp))
            .await
            .map_err(|_| PayloadError::Timeout("payload handshake"))??;
        let mut stream: TlsStream<TcpStream> = stream.into();
        configure_payload_tls(&mut stream);
        let certificate = peer_certificate_der(&stream)?;
        if certificate != self.peer.certificate.der() {
            return Err(PayloadError::PeerCertificate);
        }
        Ok(stream)
    }

    async fn send_source(
        &mut self,
        mut stream: TlsStream<TcpStream>,
        progress: Option<mpsc::Sender<u64>>,
    ) -> Result<TransferOutcome, PayloadError> {
        let expected = self.source.size;
        let outcome = write_source(
            &mut stream,
            &mut *self.source.reader,
            &self.limits,
            &self.buffers,
            progress.as_ref(),
        )
        .await?;
        if let Some(expected) = expected {
            if outcome.bytes != expected {
                return Err(PayloadError::SizeMismatch {
                    expected,
                    got: outcome.bytes,
                });
            }
        }
        tracing::debug!(bytes = outcome.bytes, "payload sent");
        Ok(outcome)
    }
}

/// A raw TCP payload connection held for a queued file.
///
/// Dropping this value closes the connection and releases the pending-connect
/// permit. No TLS state and no destination file exist until
/// [`PayloadService::receive_pending`] runs.
pub struct PendingPayload {
    tcp: TcpStream,
    peer: PayloadPeer,
    offer: PayloadOffer,
    connected_at: Instant,
    _permit: OwnedSemaphorePermit,
}

impl std::fmt::Debug for PendingPayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingPayload")
            .field("peer", &self.peer.device_id)
            .field("offer", &self.offer)
            .field("connected_at", &self.connected_at)
            .finish_non_exhaustive()
    }
}

async fn acquire_permit(
    pool: &Arc<Semaphore>,
    wait: Duration,
    name: &'static str,
) -> Result<OwnedSemaphorePermit, PayloadError> {
    let permit = timeout(wait, Arc::clone(pool).acquire_owned())
        .await
        .map_err(|_| PayloadError::Timeout(name))?
        .map_err(|_| PayloadError::Io(std::io::Error::other("payload pool closed")))?;
    Ok(permit)
}

/// Minimum interval between progress updates for one transfer.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(500);

/// Byte step that also releases a progress update.
const PROGRESS_STEP: u64 = 4 * 1024 * 1024;

/// Upper bound on the final progress send, so a full channel delays the end of
/// a transfer by at most this long.
const PROGRESS_FINISH_TIMEOUT: Duration = Duration::from_millis(100);

/// Byte step between clock checks when a progress channel is active, avoiding
/// a clock syscall on every I/O chunk while preserving 500 ms responsiveness.
const PROGRESS_CLOCK_CHECK_STEP: u64 = 512 * 1024;

/// One progress update per `PROGRESS_INTERVAL` or `PROGRESS_STEP`, plus the
/// exact final byte count.
struct ProgressThrottle {
    sender: Option<mpsc::Sender<u64>>,
    attempted: u64,
    last_clock_bytes: u64,
    sent: u64,
    last_at: Option<Instant>,
}

impl ProgressThrottle {
    fn new(sender: Option<&mpsc::Sender<u64>>) -> Self {
        let sender = sender.cloned();
        let last_at = if sender.is_some() {
            Some(Instant::now())
        } else {
            None
        };
        Self {
            sender,
            attempted: 0,
            last_clock_bytes: 0,
            sent: 0,
            last_at,
        }
    }

    #[inline]
    fn update(&mut self, bytes: u64) {
        let Some(sender) = self.sender.as_ref() else {
            return;
        };
        let since_attempted = bytes.saturating_sub(self.attempted);
        if since_attempted < PROGRESS_STEP {
            if bytes.saturating_sub(self.last_clock_bytes) < PROGRESS_CLOCK_CHECK_STEP {
                return;
            }
            self.last_clock_bytes = bytes;
            if self
                .last_at
                .is_some_and(|at| at.elapsed() < PROGRESS_INTERVAL)
            {
                return;
            }
        }
        self.attempted = bytes;
        self.last_clock_bytes = bytes;
        self.last_at = Some(Instant::now());
        if sender.try_send(bytes).is_ok() {
            self.sent = bytes;
        }
    }

    async fn finish(&mut self, bytes: u64) {
        let Some(sender) = self.sender.as_ref() else {
            return;
        };
        if bytes != self.sent {
            let _ = timeout(PROGRESS_FINISH_TIMEOUT, sender.send(bytes)).await;
        }
    }
}

async fn write_source(
    stream: &mut TlsStream<TcpStream>,
    reader: &mut (dyn AsyncRead + Send + Unpin),
    limits: &PayloadLimits,
    buffers: &IoBufferPool,
    progress: Option<&mpsc::Sender<u64>>,
) -> Result<TransferOutcome, PayloadError> {
    let io_len = effective_io_buffer_len(limits.buffer_size);
    let mut buffer = buffers.checkout(io_len);
    let mut progress = ProgressThrottle::new(progress);
    let mut sleep = std::pin::pin!(tokio::time::sleep(limits.io_timeout));
    let mut written = 0u64;
    loop {
        let read = await_with_sleep(sleep.as_mut(), limits.io_timeout, reader.read(&mut buffer))
            .await
            .map_err(|()| PayloadError::Timeout("payload source read"))??;
        if read == 0 {
            break;
        }
        await_with_sleep(
            sleep.as_mut(),
            limits.io_timeout,
            stream.write_all(&buffer[..read]),
        )
        .await
        .map_err(|()| PayloadError::Timeout("payload write"))??;
        written += read as u64;
        progress.update(written);
    }
    progress.finish(written).await;
    await_with_sleep(sleep.as_mut(), limits.io_timeout, stream.shutdown())
        .await
        .map_err(|()| PayloadError::Timeout("payload close"))??;
    Ok(TransferOutcome {
        bytes: written,
        extra_bytes: 0,
    })
}

async fn drain_rustls_buffered(
    stream: &mut TlsStream<TcpStream>,
    sink: &mut (dyn AsyncWrite + Unpin + Send),
    total: &mut u64,
    cap: u64,
) -> Result<(), PayloadError> {
    loop {
        let consumed = match stream {
            TlsStream::Client(s) => {
                let mut reader = s.get_mut().1.reader();
                match std::io::BufRead::fill_buf(&mut reader) {
                    Ok([]) => 0,
                    Ok(bytes) => {
                        let next_total = *total + bytes.len() as u64;
                        if next_total > cap {
                            return Err(PayloadError::TooLarge(cap));
                        }
                        sink.write_all(bytes).await?;
                        bytes.len()
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => 0,
                    Err(err) => return Err(PayloadError::Io(err)),
                }
            }
            TlsStream::Server(s) => {
                let mut reader = s.get_mut().1.reader();
                match std::io::BufRead::fill_buf(&mut reader) {
                    Ok([]) => 0,
                    Ok(bytes) => {
                        let next_total = *total + bytes.len() as u64;
                        if next_total > cap {
                            return Err(PayloadError::TooLarge(cap));
                        }
                        sink.write_all(bytes).await?;
                        bytes.len()
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => 0,
                    Err(err) => return Err(PayloadError::Io(err)),
                }
            }
        };
        if consumed == 0 {
            return Ok(());
        }
        Pin::new(&mut *stream).consume(consumed);
        *total += consumed as u64;
    }
}

async fn read_payload(
    stream: &mut TlsStream<TcpStream>,
    sink: &mut (dyn AsyncWrite + Unpin + Send),
    offer: PayloadOffer,
    limits: &PayloadLimits,
    progress: Option<&mpsc::Sender<u64>>,
) -> Result<TransferOutcome, PayloadError> {
    let cap = match offer.size {
        PayloadSize::Known(size) => size.saturating_add(limits.max_extra).min(limits.max_size),
        PayloadSize::Unknown => limits.max_size,
    };
    let mut progress = ProgressThrottle::new(progress);
    let mut sleep = std::pin::pin!(tokio::time::sleep(limits.io_timeout));
    let mut total = 0u64;
    loop {
        // Zero-copy, zero-allocation receive path: stream decrypted TLS
        // records directly out of rustls's plaintext queue into `sink`.
        let first_len = {
            let chunk = await_with_sleep(sleep.as_mut(), limits.io_timeout, stream.fill_buf())
                .await
                .map_err(|()| PayloadError::Timeout("payload read"))??;
            if chunk.is_empty() {
                break;
            }
            let next_total = total + chunk.len() as u64;
            if next_total > cap {
                return Err(PayloadError::TooLarge(cap));
            }
            sink.write_all(chunk).await?;
            chunk.len()
        };
        Pin::new(&mut *stream).consume(first_len);
        total += first_len as u64;
        drain_rustls_buffered(stream, sink, &mut total, cap).await?;
        progress.update(total);
    }
    progress.finish(total).await;
    sink.flush().await?;
    match offer.size {
        PayloadSize::Known(expected) if total < expected => Err(PayloadError::SizeMismatch {
            expected,
            got: total,
        }),
        PayloadSize::Known(expected) => Ok(TransferOutcome {
            bytes: total,
            extra_bytes: total - expected,
        }),
        PayloadSize::Unknown => Ok(TransferOutcome {
            bytes: total,
            extra_bytes: 0,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_default_to_the_design_values() {
        let limits = PayloadLimits::default();
        assert_eq!(limits.connect_timeout, Duration::from_secs(5));
        assert_eq!(limits.handshake_timeout, Duration::from_secs(8));
        assert_eq!(limits.accept_timeout, Duration::from_secs(30));
        assert_eq!(limits.io_timeout, Duration::from_secs(8));
        assert_eq!(limits.max_attempts, 3);
        assert_eq!(limits.max_size, 2 * 1024 * 1024 * 1024);
        assert_eq!(limits.max_extra, 64 * 1024 * 1024);
        assert_eq!(limits.buffer_size, 64 * 1024);
        assert_eq!(limits.max_active, 8);
        assert_eq!(limits.max_pending_connects, 8);
        assert_eq!(limits.port_min, 1739);
        assert_eq!(limits.port_max, 1764);
    }

    #[tokio::test]
    async fn final_progress_waits_for_a_full_channel_to_drain() {
        let (sender, mut receiver) = mpsc::channel(1);
        sender
            .try_send(1)
            .expect("the one-slot channel starts full");
        let mut throttle = ProgressThrottle::new(Some(&sender));

        let drain = async {
            let first = receiver.recv().await;
            let second = receiver.recv().await;
            (first, second)
        };
        let (_, (first, second)) = timeout(Duration::from_secs(1), async {
            tokio::join!(throttle.finish(1024), drain)
        })
        .await
        .expect("the final progress send completes");

        assert_eq!(first, Some(1), "the queued update drains first");
        assert_eq!(
            second,
            Some(1024),
            "the exact final byte count arrives after the drain"
        );
    }

    #[test]
    fn pooled_buffer_recycles_slab_on_drop() {
        let pool = IoBufferPool::default();
        let ptr_before = {
            let mut guard = pool.checkout(STREAM_FAST_BUFFER);
            guard[0] = 0xAA;
            guard.as_ptr()
        };
        let reused = pool.checkout(STREAM_FAST_BUFFER);
        assert_eq!(reused.as_ptr(), ptr_before);
    }
}
