//! UDP discovery on port 1716.

use std::collections::BTreeSet;
use std::net::{Ipv4Addr, SocketAddr};

use handfast_proto::{DiscoveryAnnouncement, Identity, Packet};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;

use crate::error::Result;

/// KDE Connect's well-known discovery port.
pub const DISCOVERY_PORT: u16 = 1716;

/// Bounds how long one `recv` call can hold the task before yielding.
const MALFORMED_DATAGRAM_BUDGET: usize = 32;

#[derive(Default)]
struct MalformedBudget {
    seen: usize,
}

impl MalformedBudget {
    fn record_and_should_yield(&mut self) -> bool {
        self.seen += 1;
        if self.seen >= MALFORMED_DATAGRAM_BUDGET {
            self.seen = 0;
            return true;
        }
        false
    }
}

/// UDP discovery socket bound to a local port.
pub struct Discovery {
    socket: UdpSocket,
    identity: Identity,
    announcement_bytes: Vec<u8>,
    recv_buf: tokio::sync::Mutex<Vec<u8>>,
    port: u16,
    extra_broadcast_targets: Vec<SocketAddr>,
}

impl Discovery {
    /// Bind a discovery socket.
    ///
    /// The identity's `tcpPort` is set to `tcp_port` when it is missing.
    ///
    /// # Errors
    ///
    /// Fails when the UDP socket cannot be configured or bound.
    pub async fn bind(mut identity: Identity, port: u16, tcp_port: u16) -> Result<Self> {
        if identity.tcp_port.is_none() {
            identity.tcp_port = Some(tcp_port);
        }
        let announcement_packet = identity.to_packet()?;
        let announcement_bytes = serde_json::to_vec(&announcement_packet)?;
        let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        // SO_REUSEADDR lets a restart rebind a port still held by a closing
        // socket. It is Unix only, matching the TCP listener; on Windows it
        // would let another local process bind the same port.
        #[cfg(unix)]
        socket.set_reuse_address(true)?;
        socket.set_broadcast(true)?;
        socket.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)).into())?;
        socket.set_nonblocking(true)?;
        let std_socket: std::net::UdpSocket = socket.into();
        #[cfg(windows)]
        win_udp::disable_connreset(&std_socket);
        let socket = UdpSocket::from_std(std_socket)?;
        Ok(Self {
            socket,
            identity,
            announcement_bytes,
            recv_buf: tokio::sync::Mutex::new(vec![0u8; 64 * 1024]),
            port,
            extra_broadcast_targets: Vec::new(),
        })
    }

    /// Local socket address.
    ///
    /// # Errors
    ///
    /// Fails when the socket is no longer bound.
    pub fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.socket.local_addr()?)
    }

    /// The identity this socket announces.
    #[must_use]
    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// Configure additional broadcast or unicast targets included by
    /// [`Self::announce_broadcast`].
    pub fn set_extra_broadcast_targets(&mut self, targets: Vec<SocketAddr>) {
        self.extra_broadcast_targets = targets;
    }

    /// Compute the deduplicated list of IPv4 broadcast targets (detected active
    /// non-loopback IPv4 subnet broadcasts, any configured extra targets, and
    /// `255.255.255.255:<port>`).
    #[must_use]
    pub fn broadcast_targets(&self) -> Vec<SocketAddr> {
        let mut targets = BTreeSet::new();
        for addr in detect_ipv4_subnet_broadcasts(&self.socket) {
            targets.insert(SocketAddr::from((addr, self.port)));
        }
        for target in &self.extra_broadcast_targets {
            targets.insert(*target);
        }
        targets.insert(SocketAddr::from((Ipv4Addr::BROADCAST, self.port)));
        targets.into_iter().collect()
    }

    /// Send one discovery announcement to a target.
    ///
    /// # Errors
    ///
    /// Fails when the identity cannot be encoded or the datagram is rejected.
    pub async fn announce(&self, target: SocketAddr) -> Result<()> {
        self.socket
            .send_to(&self.announcement_bytes, target)
            .await?;
        Ok(())
    }

    /// Send an announcement to all active non-loopback IPv4 subnet broadcast
    /// addresses alongside `255.255.255.255`.
    ///
    /// Succeeds when at least one broadcast target accepts the datagram so an
    /// unreachable virtual adapter does not suppress LAN discovery.
    ///
    /// # Errors
    ///
    /// Fails when the identity cannot be encoded or every target send fails.
    pub async fn announce_broadcast(&self) -> Result<()> {
        let targets = self.broadcast_targets();
        let mut sent = 0usize;
        let mut last_error = None;
        for target in targets {
            match self.socket.send_to(&self.announcement_bytes, target).await {
                Ok(_) => sent += 1,
                Err(error) => {
                    tracing::debug!(%target, %error, "broadcast send failed on target");
                    last_error = Some(error);
                }
            }
        }
        if sent > 0 {
            return Ok(());
        }
        if let Some(error) = last_error {
            return Err(error.into());
        }
        Ok(())
    }

    /// Receive the next valid discovery announcement.
    ///
    /// Accepts the desktop minimal packet and the Android full identity
    /// packet. Malformed datagrams, ports outside the KDE Connect range and
    /// transient UDP errors (such as Windows ICMP `WSAECONNRESET`) are ignored.
    /// Wrap this call in a timeout to bound the wait.
    ///
    /// # Errors
    ///
    /// Fails when the socket read fails with a non-transient error.
    pub async fn recv(&self) -> Result<(SocketAddr, DiscoveryAnnouncement)> {
        let mut buffer = self.recv_buf.lock().await;
        let mut budget = MalformedBudget::default();
        loop {
            let (size, address) = match self.socket.recv_from(&mut buffer).await {
                Ok(received) => received,
                Err(error) if is_transient_udp_recv_error(&error) => {
                    tracing::debug!(%error, "ignoring transient discovery recv error");
                    if budget.record_and_should_yield() {
                        tokio::task::yield_now().await;
                    }
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            let ignored = match serde_json::from_slice::<Packet>(&buffer[..size]) {
                Ok(packet) => match DiscoveryAnnouncement::from_packet(&packet) {
                    Ok(announcement) => return Ok((address, announcement)),
                    Err(error) => {
                        tracing::debug!(%address, %error, "ignoring invalid discovery announcement");
                        true
                    }
                },
                Err(error) => {
                    tracing::debug!(%address, %error, "ignoring malformed discovery datagram");
                    true
                }
            };
            if ignored && budget.record_and_should_yield() {
                tokio::task::yield_now().await;
            }
        }
    }
}

/// Whether a UDP `recv_from` error is transient and must not kill discovery.
///
/// On Windows, an outbound UDP packet hitting an ICMP Port Unreachable can
/// surface on the next `recv_from` as `WSAECONNRESET` (10054) or `WSAENETRESET`
/// (10052).
fn is_transient_udp_recv_error(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::Interrupted
            | std::io::ErrorKind::WouldBlock
    ) || matches!(error.raw_os_error(), Some(10052 | 10054))
}

/// Compute a directed IPv4 subnet broadcast address `(ip & mask) | !mask`, or
/// `None` for loopback, unspecified, link-local-zero, or `/32` host masks.
fn directed_ipv4_broadcast(ip: Ipv4Addr, mask: Ipv4Addr) -> Option<Ipv4Addr> {
    if ip.is_unspecified() || ip.is_loopback() || ip.is_multicast() {
        return None;
    }
    let ip_bits = u32::from(ip);
    let mask_bits = u32::from(mask);
    if mask_bits == 0 || mask_bits == u32::MAX {
        return None;
    }
    let broadcast = Ipv4Addr::from((ip_bits & mask_bits) | !mask_bits);
    if broadcast == Ipv4Addr::BROADCAST || broadcast.is_loopback() {
        return None;
    }
    Some(broadcast)
}

#[cfg(windows)]
fn detect_ipv4_subnet_broadcasts(socket: &UdpSocket) -> Vec<Ipv4Addr> {
    win_udp::ipv4_subnet_broadcasts(socket)
}

#[cfg(target_os = "linux")]
fn detect_ipv4_subnet_broadcasts(_socket: &UdpSocket) -> Vec<Ipv4Addr> {
    let Ok(contents) = std::fs::read_to_string("/proc/net/route") else {
        return Vec::new();
    };
    parse_linux_proc_net_route(&contents)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn detect_ipv4_subnet_broadcasts(_socket: &UdpSocket) -> Vec<Ipv4Addr> {
    Vec::new()
}

/// Parse Linux `/proc/net/route` rows (little-endian hex IPv4 fields) into
/// directed subnet broadcast addresses for active directly connected routes.
#[cfg(any(target_os = "linux", test))]
fn parse_linux_proc_net_route(contents: &str) -> Vec<Ipv4Addr> {
    const RTF_UP: u32 = 0x0001;
    let mut out = BTreeSet::new();
    for line in contents.lines().skip(1) {
        let mut cols = line.split_whitespace();
        let Some(_iface) = cols.next() else {
            continue;
        };
        let Some(dest_hex) = cols.next() else {
            continue;
        };
        let Some(gw_hex) = cols.next() else {
            continue;
        };
        let Some(flags_hex) = cols.next() else {
            continue;
        };
        let _ = cols.next(); // RefCnt
        let _ = cols.next(); // Use
        let _ = cols.next(); // Metric
        let Some(mask_hex) = cols.next() else {
            continue;
        };
        let (Ok(dest_le), Ok(gw_le), Ok(flags), Ok(mask_le)) = (
            u32::from_str_radix(dest_hex, 16),
            u32::from_str_radix(gw_hex, 16),
            u32::from_str_radix(flags_hex, 16),
            u32::from_str_radix(mask_hex, 16),
        ) else {
            continue;
        };
        if (flags & RTF_UP) == 0 || gw_le != 0 {
            continue;
        }
        let ip = Ipv4Addr::from(dest_le.to_ne_bytes());
        let mask = Ipv4Addr::from(mask_le.to_ne_bytes());
        if let Some(bcast) = directed_ipv4_broadcast(ip, mask) {
            out.insert(bcast);
        }
    }
    out.into_iter().collect()
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod win_udp {
    use std::collections::BTreeSet;
    use std::net::Ipv4Addr;
    use std::os::windows::io::AsRawSocket;

    use tokio::net::UdpSocket;

    use super::directed_ipv4_broadcast;

    /// `_WSAIOW(IOC_VENDOR, 12)` — disables ICMP Port Unreachable turning into
    /// `WSAECONNRESET` on subsequent `recv_from` calls.
    const SIO_UDP_CONNRESET: u32 = 0x9800_000C;
    /// `_IOR('t', 127, u_long)` — returns `INTERFACE_INFO` entries for IPv4
    /// interfaces without requiring `iphlpapi`.
    const SIO_GET_INTERFACE_LIST: u32 = 0x4004_747F;

    const AF_INET: u16 = 2;
    const IFF_UP: u32 = 0x0000_0001;
    const IFF_BROADCAST: u32 = 0x0000_0002;
    const IFF_LOOPBACK: u32 = 0x0000_0004;

    /// Win32 `INTERFACE_INFO` (`ws2tcpip.h`): 4-byte flags followed by three
    /// 24-byte `sockaddr_gen` unions (`iiAddress`, `iiBroadcastAddress`,
    /// `iiNetmask`).
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct SockaddrGen {
        words: [u16; 12],
    }

    impl SockaddrGen {
        fn ipv4(self) -> Option<Ipv4Addr> {
            if self.words[0] != AF_INET {
                return None;
            }
            let low = self.words[2].to_ne_bytes();
            let high = self.words[3].to_ne_bytes();
            Some(Ipv4Addr::new(low[0], low[1], high[0], high[1]))
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct InterfaceInfo {
        ii_flags: u32,
        ii_address: SockaddrGen,
        ii_broadcast: SockaddrGen,
        ii_netmask: SockaddrGen,
    }

    #[link(name = "ws2_32")]
    extern "system" {
        fn WSAIoctl(
            s: usize,
            dwIoControlCode: u32,
            lpvInBuffer: *const core::ffi::c_void,
            cbInBuffer: u32,
            lpvOutBuffer: *mut core::ffi::c_void,
            cbOutBuffer: u32,
            lpcbBytesReturned: *mut u32,
            lpOverlapped: *mut core::ffi::c_void,
            lpCompletionRoutine: *mut core::ffi::c_void,
        ) -> i32;
    }

    pub(super) fn disable_connreset(socket: &std::net::UdpSocket) {
        let raw = socket.as_raw_socket() as usize;
        let new_behavior: u32 = 0;
        let mut bytes_returned: u32 = 0;
        // SAFETY: `raw` is a live Win32 UDP socket owned by `socket`,
        // `new_behavior` is a 4-byte `BOOL` (`FALSE`), and `bytes_returned` is a
        // valid stack `DWORD` with no overlapped operation.
        let _ = unsafe {
            WSAIoctl(
                raw,
                SIO_UDP_CONNRESET,
                (&raw const new_behavior).cast(),
                core::mem::size_of::<u32>() as u32,
                core::ptr::null_mut(),
                0,
                &raw mut bytes_returned,
                core::ptr::null_mut(),
                core::ptr::null_mut(),
            )
        };
    }

    pub(super) fn ipv4_subnet_broadcasts(socket: &UdpSocket) -> Vec<Ipv4Addr> {
        const MAX_INTERFACES: usize = 64;
        let raw = socket.as_raw_socket() as usize;
        let mut entries = [InterfaceInfo::default(); MAX_INTERFACES];
        let mut bytes_returned: u32 = 0;
        // SAFETY: `raw` is a live Win32 IPv4 UDP socket, `entries` is a valid
        // writable buffer of `MAX_INTERFACES` `INTERFACE_INFO` structs, and
        // `bytes_returned` receives the populated byte count synchronously.
        let rc = unsafe {
            WSAIoctl(
                raw,
                SIO_GET_INTERFACE_LIST,
                core::ptr::null(),
                0,
                entries.as_mut_ptr().cast(),
                core::mem::size_of_val(&entries) as u32,
                &raw mut bytes_returned,
                core::ptr::null_mut(),
                core::ptr::null_mut(),
            )
        };
        if rc != 0 {
            return Vec::new();
        }
        let count =
            (bytes_returned as usize / core::mem::size_of::<InterfaceInfo>()).min(MAX_INTERFACES);
        let mut out = BTreeSet::new();
        for info in &entries[..count] {
            if (info.ii_flags & IFF_UP) == 0
                || (info.ii_flags & IFF_BROADCAST) == 0
                || (info.ii_flags & IFF_LOOPBACK) != 0
            {
                continue;
            }
            if let (Some(ip), Some(mask)) = (info.ii_address.ipv4(), info.ii_netmask.ipv4()) {
                if let Some(bcast) = directed_ipv4_broadcast(ip, mask) {
                    out.insert(bcast);
                }
            }
        }
        out.into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use handfast_proto::{types, Capabilities, DeviceId, DeviceName, DeviceType, Identity};
    use std::time::Duration;

    fn identity(name: &str) -> Identity {
        let capabilities = Capabilities::new([types::PING], [types::PING]).unwrap();
        Identity::new(
            DeviceId::generate(),
            DeviceName::new(name),
            DeviceType::Desktop,
            capabilities,
            None,
        )
    }

    async fn bind_receiver() -> (Discovery, SocketAddr) {
        let receiver = Discovery::bind(identity("receiver"), 0, 1716)
            .await
            .unwrap();
        let port = receiver.local_addr().unwrap().port();
        (receiver, SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
    }

    fn desktop_datagram(port: u16) -> String {
        format!(
            r#"{{"id":0,"type":"kdeconnect.identity","body":{{"deviceId":"0f1e2d3c4b5a69788796a5b4c3d2e1f0","deviceName":"kde-desktop","protocolVersion":8,"tcpPort":{port}}}}}"#
        )
    }

    #[tokio::test]
    async fn full_identity_announcement_round_trip() {
        let (receiver, target) = bind_receiver().await;
        let sender = Discovery::bind(identity("sender"), 0, 1716).await.unwrap();
        sender.announce(target).await.unwrap();

        let (address, received) = tokio::time::timeout(Duration::from_secs(5), receiver.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(address.ip(), Ipv4Addr::LOCALHOST);
        assert_eq!(received.device_name.as_str(), "sender");
        assert_eq!(received.device_type, DeviceType::Desktop);
        assert_eq!(received.tcp_port, 1716);
    }

    #[tokio::test]
    async fn desktop_four_field_datagram_is_accepted() {
        let (receiver, target) = bind_receiver().await;
        let raw = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        raw.send_to(desktop_datagram(1716).as_bytes(), target)
            .await
            .unwrap();

        let (_, received) = tokio::time::timeout(Duration::from_secs(5), receiver.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            received.device_id.as_str(),
            "0f1e2d3c4b5a69788796a5b4c3d2e1f0"
        );
        assert_eq!(received.device_name.as_str(), "kde-desktop");
        assert_eq!(received.device_type, DeviceType::Unknown);
        assert_eq!(received.tcp_port, 1716);
    }

    #[tokio::test]
    async fn malformed_datagrams_are_ignored() {
        let (receiver, target) = bind_receiver().await;
        let raw = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        for datagram in [
            "{not json".as_bytes(),
            br#"{"type":"kdeconnect.ping","body":{}}"#.as_slice(),
            br#"{"type":"kdeconnect.identity","body":{"deviceId":"short","protocolVersion":8,"tcpPort":1716}}"#.as_slice(),
        ] {
            raw.send_to(datagram, target).await.unwrap();
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(500), receiver.recv())
                .await
                .is_err(),
            "a malformed datagram was accepted"
        );
    }

    #[test]
    fn malformed_budget_yields_every_thirty_two_datagrams() {
        let mut budget = MalformedBudget::default();
        for _ in 0..MALFORMED_DATAGRAM_BUDGET - 1 {
            assert!(!budget.record_and_should_yield());
        }
        assert!(
            budget.record_and_should_yield(),
            "the thirty-second datagram yields"
        );
        assert!(
            !budget.record_and_should_yield(),
            "the budget resets after a yield"
        );
    }

    #[tokio::test]
    async fn a_valid_announcement_after_the_malformed_budget_is_accepted() {
        let (receiver, target) = bind_receiver().await;
        let raw = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        for _ in 0..MALFORMED_DATAGRAM_BUDGET + 8 {
            raw.send_to(b"{not json", target).await.unwrap();
        }
        raw.send_to(desktop_datagram(1716).as_bytes(), target)
            .await
            .unwrap();

        let (_, received) = tokio::time::timeout(Duration::from_secs(5), receiver.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(received.device_name.as_str(), "kde-desktop");
    }

    #[tokio::test]
    async fn out_of_range_ports_are_ignored() {
        let (receiver, target) = bind_receiver().await;
        let raw = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        for port in [0, 1715, 1765, u16::MAX] {
            raw.send_to(desktop_datagram(port).as_bytes(), target)
                .await
                .unwrap();
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(500), receiver.recv())
                .await
                .is_err(),
            "an out-of-range port was accepted"
        );
    }

    #[test]
    fn well_known_port_matches_upstream() {
        assert_eq!(DISCOVERY_PORT, 1716);
    }

    #[tokio::test]
    async fn sending_to_closed_udp_port_does_not_kill_next_recv_on_windows() {
        // Sending a UDP datagram to an unbound loopback port triggers an ICMP
        // Port Unreachable on Windows, which previously failed `recv_from` with
        // WSAECONNRESET (10054). Verify `Discovery` survives and receives the
        // next valid announcement.
        let probe = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let closed_port = probe.local_addr().unwrap().port();
        drop(probe);

        let (receiver, receiver_addr) = bind_receiver().await;
        let _ = receiver
            .announce(SocketAddr::from((Ipv4Addr::LOCALHOST, closed_port)))
            .await;

        let sender = Discovery::bind(identity("after-icmp"), 0, 1716)
            .await
            .unwrap();
        sender.announce(receiver_addr).await.unwrap();

        let (_, received) = tokio::time::timeout(Duration::from_secs(5), receiver.recv())
            .await
            .expect("discovery recv timed out")
            .expect("discovery recv must not fail on ICMP port unreachable");
        assert_eq!(received.device_name.as_str(), "after-icmp");
    }

    #[tokio::test]
    async fn broadcast_targets_include_subnet_extra_and_global_broadcast() {
        let (receiver, receiver_addr) = bind_receiver().await;
        let mut sender = Discovery::bind(identity("multi-bcast"), 0, 1716)
            .await
            .unwrap();
        sender.set_extra_broadcast_targets(vec![receiver_addr]);
        let targets = sender.broadcast_targets();
        assert!(targets.contains(&receiver_addr));
        assert!(targets.contains(&SocketAddr::from((Ipv4Addr::BROADCAST, 0))));

        sender.announce_broadcast().await.unwrap();
        let (_, received) = tokio::time::timeout(Duration::from_secs(5), receiver.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(received.device_name.as_str(), "multi-bcast");
    }

    #[test]
    fn directed_broadcast_and_linux_route_parser_compute_expected_subnets() {
        assert_eq!(
            directed_ipv4_broadcast(
                Ipv4Addr::new(192, 168, 1, 42),
                Ipv4Addr::new(255, 255, 255, 0)
            ),
            Some(Ipv4Addr::new(192, 168, 1, 255))
        );
        assert_eq!(
            directed_ipv4_broadcast(Ipv4Addr::new(127, 0, 0, 1), Ipv4Addr::new(255, 0, 0, 0)),
            None
        );
        let sample =
            "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
                      wlan0\t00000000\t0101A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0\n\
                      wlan0\t0001A8C0\t00000000\t0001\t0\t0\t600\t00FFFFFF\t0\t0\t0\n";
        assert_eq!(
            parse_linux_proc_net_route(sample),
            vec![Ipv4Addr::new(192, 168, 1, 255)]
        );
    }
}
