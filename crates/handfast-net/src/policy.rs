//! Admission policy for unpaired links and inbound connections.
//!
//! The policy is the only owner of the unpaired slot count, the per-IP pending
//! handshake count and the inbound per-IP window. The manager creates one
//! policy and clones it into handshake tasks. A short mutex keeps the caps
//! exact across concurrent accepts; it does not guard sockets or link state.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use handfast_proto::DeviceId;

use crate::error::{NetError, Result};
use crate::identity::PeerTrust;
use crate::link::LinkLimits;

/// Minimum idle time without inbound traffic before a fresh UDP discovery
/// announcement from an already-connected paired peer triggers a non-destructive
/// replacement dial to recover from half-open/crashed mobile sockets without
/// disrupting active file transfers or normal periodic broadcasts.
pub(crate) const STALE_LINK_REDIAL_IDLE: Duration = Duration::from_secs(25);

/// Cooldown between rediscovery replacement probes for the same active peer.
pub(crate) const STALE_LINK_REDIAL_COOLDOWN: Duration = Duration::from_secs(15);

/// Maximum outbound dial backoff for paired (pinned) peers so force-stopping
/// and relaunching a mobile app reconnects promptly.
pub(crate) const PAIRED_MAX_BACKOFF: Duration = Duration::from_secs(5);

#[derive(Debug)]
struct PolicyState {
    unpaired: usize,
    /// Per-IP rate-limit window: `(window_start, attempts_in_window)`.
    inbound: HashMap<IpAddr, (Instant, u8)>,
    pending: HashMap<IpAddr, usize>,
}

/// The admission policy shared by the manager and its handshake tasks.
#[derive(Clone)]
pub struct LinkPolicy {
    state: Arc<Mutex<PolicyState>>,
    limits: LinkLimits,
}

impl LinkPolicy {
    /// Build a policy with the given limits.
    #[must_use]
    pub fn new(limits: LinkLimits) -> Self {
        Self {
            state: Arc::new(Mutex::new(PolicyState {
                unpaired: 0,
                inbound: HashMap::new(),
                pending: HashMap::new(),
            })),
            limits,
        }
    }

    /// Reserve one pending handshake slot for an inbound address.
    ///
    /// The manager calls this at accept, before the plaintext hello, so silent
    /// connections cannot hold the whole pending pool. One address may hold at
    /// most half of [`LinkLimits::max_pending`], and never less than one slot;
    /// the rest stay free for other addresses. The returned permit releases the
    /// slot on drop.
    ///
    /// # Errors
    ///
    /// Fails when the address already holds its share of the pending slots.
    pub fn reserve_pending(&self, address: IpAddr) -> Result<PendingPermit> {
        let limit = (self.limits.max_pending / 2).max(1);
        let mut state = self.lock();
        let held = state.pending.get(&address).copied().unwrap_or_default();
        if held >= limit {
            return Err(NetError::Admission(format!(
                "pending handshake cap reached for {address}"
            )));
        }
        state.pending.insert(address, held + 1);
        drop(state);
        Ok(PendingPermit {
            state: Arc::clone(&self.state),
            address,
        })
    }

    /// Reserve a slot for an incoming connection.
    ///
    /// Every inbound connection passes the per-IP rate window (unpaired peers
    /// allow 1 attempt per window; claimed pinned peers allow a bounded burst
    /// of 2 attempts per window so legitimate rapid mobile relaunches succeed
    /// immediately while preventing unauthenticated LAN TLS-handshake floods).
    /// An unpaired peer also consumes one of the unpaired slots; a pinned peer
    /// does not. The returned permit releases its slot on drop.
    ///
    /// # Errors
    ///
    /// Fails when the IP exceeds its per-window allowance or every unpaired
    /// slot is reserved or active.
    pub fn reserve_incoming(
        &self,
        address: IpAddr,
        peer: &DeviceId,
        trust: PeerTrust,
    ) -> Result<AdmissionPermit> {
        self.reserve_incoming_at(address, peer, trust, Instant::now())
    }

    /// Reserve a slot for an incoming connection at an explicit monotonic
    /// timestamp `now`, allowing deterministic policy verification without
    /// wall-clock sleeps.
    ///
    /// # Errors
    ///
    /// Fails when the IP exceeds its per-window allowance or every unpaired
    /// slot is reserved or active.
    pub fn reserve_incoming_at(
        &self,
        address: IpAddr,
        peer: &DeviceId,
        trust: PeerTrust,
        now: Instant,
    ) -> Result<AdmissionPermit> {
        let mut state = self.lock();
        let max_in_window: u8 = match trust {
            PeerTrust::Pinned(_) => 2,
            PeerTrust::Unpaired => 1,
        };

        if let Some((window_start, count)) = state.inbound.get_mut(&address) {
            if now.saturating_duration_since(*window_start) < self.limits.per_ip_interval {
                if *count >= max_in_window {
                    return Err(NetError::Admission(format!(
                        "inbound connection from {address} inside the rate window"
                    )));
                }
                *count = count.saturating_add(1);
            } else {
                *window_start = now;
                *count = 1;
            }
        } else {
            if state.inbound.len() >= self.limits.rate_limit_entries {
                if let Some(oldest) = state
                    .inbound
                    .iter()
                    .min_by_key(|(_, (instant, _))| *instant)
                    .map(|(ip, _)| *ip)
                {
                    state.inbound.remove(&oldest);
                }
            }
            state.inbound.insert(address, (now, 1));
        }

        self.reserve_unpaired(state, peer, trust)
    }

    /// Reserve a slot for an outgoing dial.
    ///
    /// This reserves the unpaired slot but does not mark the inbound per-IP
    /// window, so the reciprocal accept of a simultaneously discovering peer
    /// is not rejected. Per-peer backoff handles retries.
    ///
    /// # Errors
    ///
    /// Fails when every unpaired slot is reserved or active.
    pub fn reserve_outgoing(&self, peer: &DeviceId, trust: PeerTrust) -> Result<AdmissionPermit> {
        let state = self.lock();
        self.reserve_unpaired(state, peer, trust)
    }

    fn reserve_unpaired(
        &self,
        mut state: MutexGuard<'_, PolicyState>,
        peer: &DeviceId,
        trust: PeerTrust,
    ) -> Result<AdmissionPermit> {
        let unpaired = matches!(trust, PeerTrust::Unpaired);
        if unpaired {
            if state.unpaired >= self.limits.max_unpaired_links {
                return Err(NetError::Admission(format!(
                    "unpaired link cap reached for {peer}"
                )));
            }
            state.unpaired += 1;
        }
        drop(state);
        Ok(AdmissionPermit {
            state: Arc::clone(&self.state),
            unpaired,
        })
    }

    fn lock(&self) -> MutexGuard<'_, PolicyState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A reserved unpaired slot. Dropping it releases the slot.
pub struct AdmissionPermit {
    state: Arc<Mutex<PolicyState>>,
    unpaired: bool,
}

impl AdmissionPermit {
    /// Whether this permit consumes an unpaired slot.
    #[must_use]
    pub(crate) fn is_unpaired(&self) -> bool {
        self.unpaired
    }
}

impl Drop for AdmissionPermit {
    fn drop(&mut self) {
        if self.unpaired {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.unpaired = state.unpaired.saturating_sub(1);
        }
    }
}

/// A reserved per-IP pending handshake slot. Dropping it releases the slot.
pub struct PendingPermit {
    state: Arc<Mutex<PolicyState>>,
    address: IpAddr,
}

impl Drop for PendingPermit {
    fn drop(&mut self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let released = match state.pending.get_mut(&self.address) {
            Some(held) => {
                *held = held.saturating_sub(1);
                *held == 0
            }
            None => false,
        };
        if released {
            state.pending.remove(&self.address);
        }
    }
}

/// Snapshot of an active link's observable state needed by [`PeerScheduler`]
/// to decide whether a fresh discovery announcement should trigger a
/// non-destructive replacement probe.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ActiveLinkProbe {
    pub paired: bool,
    pub remote_addr: SocketAddr,
    pub announced_tcp_port: Option<u16>,
    pub last_inbound: Instant,
    pub last_redial_probe: Option<Instant>,
}

/// Decision returned by [`PeerScheduler::consider_peer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DialDecision {
    /// Do not initiate an outbound dial.
    Skip,
    /// Dial `addr` for an inactive peer.
    Dial(SocketAddr),
    /// Non-destructively probe `addr` for an active paired peer whose endpoint
    /// changed or whose link has gone silent.
    ProbeActive {
        addr: SocketAddr,
        endpoint_changed: bool,
    },
}

#[derive(Debug)]
struct PeerState {
    addr: SocketAddr,
    last_seen: Instant,
    failures: u32,
    next_attempt: Instant,
}

/// Clock-injected in-process peer discovery, backoff, TTL, and stale-link
/// redial state machine decoupled from TCP/TLS I/O.
#[derive(Debug)]
pub(crate) struct PeerScheduler {
    peers: HashMap<DeviceId, PeerState>,
    max_known_peers: usize,
    peer_ttl: Duration,
}

impl PeerScheduler {
    #[must_use]
    pub(crate) fn new(max_known_peers: usize, peer_ttl: Duration) -> Self {
        Self {
            peers: HashMap::new(),
            max_known_peers,
            peer_ttl,
        }
    }

    /// Last discovered TCP listen port recorded for `id`, if known.
    #[must_use]
    pub(crate) fn known_port(&self, id: &DeviceId) -> Option<u16> {
        self.peers.get(id).map(|state| state.addr.port())
    }

    /// Evaluate a UDP discovery sighting at explicit monotonic time `now`.
    pub(crate) fn consider_peer(
        &mut self,
        id: &DeviceId,
        addr: SocketAddr,
        active: Option<ActiveLinkProbe>,
        active_ids: &HashSet<DeviceId>,
        has_pending_outbound: bool,
        now: Instant,
    ) -> DialDecision {
        let is_active = active.is_some();
        if !is_active && !self.remember_peer(id.clone(), addr, active_ids, now) {
            return DialDecision::Skip;
        }
        if has_pending_outbound {
            return DialDecision::Skip;
        }
        if let Some(state) = self.peers.get(id) {
            if state.next_attempt > now {
                return DialDecision::Skip;
            }
        }
        if let Some(active) = active {
            if !active.paired {
                return DialDecision::Skip;
            }
            let endpoint_changed = active.remote_addr.ip() != addr.ip()
                || active
                    .announced_tcp_port
                    .is_some_and(|port| port != addr.port());
            let link_idle =
                now.saturating_duration_since(active.last_inbound) >= STALE_LINK_REDIAL_IDLE;
            let cooldown_elapsed = active.last_redial_probe.is_none_or(|last| {
                now.saturating_duration_since(last) >= STALE_LINK_REDIAL_COOLDOWN
            });
            if (!endpoint_changed && !link_idle) || !cooldown_elapsed {
                return DialDecision::Skip;
            }
            return DialDecision::ProbeActive {
                addr,
                endpoint_changed,
            };
        }
        match self.peers.get(id) {
            Some(state) => DialDecision::Dial(state.addr),
            None => DialDecision::Skip,
        }
    }

    /// Reset failure backoff after a successful outbound handshake.
    pub(crate) fn record_dial_success(&mut self, id: &DeviceId, now: Instant) {
        if let Some(state) = self.peers.get_mut(id) {
            state.failures = 0;
            state.next_attempt = now;
            state.last_seen = now;
        }
    }

    /// Advance exponential backoff after a failed outbound handshake.
    pub(crate) fn record_dial_failure(&mut self, id: &DeviceId, pinned: bool, now: Instant) {
        if let Some(state) = self.peers.get_mut(id) {
            state.failures = state.failures.saturating_add(1);
            let exponent = state.failures.saturating_sub(1).min(4);
            let backoff = if pinned {
                Duration::from_secs(2u64.pow(exponent.min(2))).min(PAIRED_MAX_BACKOFF)
            } else {
                Duration::from_secs(5 * 2u64.pow(exponent)).min(Duration::from_secs(60))
            };
            state.next_attempt = now + backoff;
        }
    }

    /// Evict inactive peer sightings older than `peer_ttl`.
    pub(crate) fn expire_idle(&mut self, active_ids: &HashSet<DeviceId>, now: Instant) {
        let ttl = self.peer_ttl;
        self.peers.retain(|id, state| {
            active_ids.contains(id) || now.saturating_duration_since(state.last_seen) <= ttl
        });
    }

    fn remember_peer(
        &mut self,
        id: DeviceId,
        addr: SocketAddr,
        active_ids: &HashSet<DeviceId>,
        now: Instant,
    ) -> bool {
        if let Some(state) = self.peers.get_mut(&id) {
            state.addr = addr;
            state.last_seen = now;
            return true;
        }
        if self.peers.len() >= self.max_known_peers {
            let victim = self
                .peers
                .iter()
                .filter(|(peer, _)| !active_ids.contains(*peer))
                .min_by_key(|(_, state)| state.last_seen)
                .map(|(peer, _)| peer.clone());
            match victim {
                Some(victim) => {
                    self.peers.remove(&victim);
                }
                None => return false,
            }
        }
        self.peers.insert(
            id,
            PeerState {
                addr,
                last_seen: now,
                failures: 0,
                next_attempt: now,
            },
        );
        true
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;
    use std::time::Duration;

    use super::*;
    use crate::identity::Fingerprint;

    const PEER: &str = "0123456789abcdef0123456789abcdef";

    fn peer() -> DeviceId {
        DeviceId::new(PEER).expect("the test device ID is valid")
    }

    fn limits() -> LinkLimits {
        LinkLimits::default()
    }

    fn address(last: u8) -> IpAddr {
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, last))
    }

    #[test]
    fn one_ip_cannot_reserve_every_pending_slot() {
        let policy = LinkPolicy::new(LinkLimits {
            max_pending: 4,
            ..limits()
        });
        let mut held = Vec::new();
        for _ in 0..4 {
            if let Ok(permit) = policy.reserve_pending(address(1)) {
                held.push(permit);
            }
        }
        assert!(held.len() < 4, "one IP never holds the whole pending pool");
        assert!(
            policy.reserve_pending(address(2)).is_ok(),
            "another IP is admitted while the first holds its share"
        );
        held.clear();
        assert!(
            policy.reserve_pending(address(1)).is_ok(),
            "dropping the permits frees the IP's share"
        );
    }

    #[test]
    fn reserve_incoming_rejects_the_43rd_unpaired_link() {
        let policy = LinkPolicy::new(LinkLimits {
            per_ip_interval: Duration::ZERO,
            ..limits()
        });
        let mut permits = Vec::new();
        for _ in 0..42 {
            permits.push(
                policy
                    .reserve_incoming(address(1), &peer(), PeerTrust::Unpaired)
                    .expect("the first 42 unpaired slots are admitted"),
            );
        }
        assert!(matches!(
            policy.reserve_incoming(address(1), &peer(), PeerTrust::Unpaired),
            Err(NetError::Admission(_))
        ));
    }

    #[test]
    fn reserve_outgoing_counts_against_the_unpaired_cap() {
        let policy = LinkPolicy::new(LinkLimits {
            max_unpaired_links: 1,
            ..limits()
        });
        let permit = policy
            .reserve_outgoing(&peer(), PeerTrust::Unpaired)
            .expect("the first outbound slot is admitted");
        assert!(matches!(
            policy.reserve_outgoing(&peer(), PeerTrust::Unpaired),
            Err(NetError::Admission(_))
        ));
        drop(permit);
        assert!(policy
            .reserve_outgoing(&peer(), PeerTrust::Unpaired)
            .is_ok());
    }

    #[test]
    fn paired_peer_does_not_consume_an_unpaired_slot() {
        let policy = LinkPolicy::new(LinkLimits {
            max_unpaired_links: 0,
            per_ip_interval: Duration::ZERO,
            ..limits()
        });
        let pin = Fingerprint::of_certificate(b"certificate");
        assert!(policy
            .reserve_incoming(address(1), &peer(), PeerTrust::Pinned(pin))
            .is_ok());
    }

    #[test]
    fn inbound_window_rejects_one_ip_inside_the_interval() {
        let policy = LinkPolicy::new(LinkLimits {
            per_ip_interval: Duration::from_millis(80),
            ..limits()
        });
        let t0 = Instant::now();
        assert!(policy
            .reserve_incoming_at(address(1), &peer(), PeerTrust::Unpaired, t0)
            .is_ok());
        assert!(matches!(
            policy.reserve_incoming_at(
                address(1),
                &peer(),
                PeerTrust::Unpaired,
                t0 + Duration::from_millis(40)
            ),
            Err(NetError::Admission(_))
        ));
        assert!(policy
            .reserve_incoming_at(
                address(1),
                &peer(),
                PeerTrust::Unpaired,
                t0 + Duration::from_millis(80)
            )
            .is_ok());
    }

    #[test]
    fn outbound_reservation_does_not_mark_the_inbound_window() {
        let policy = LinkPolicy::new(LinkLimits {
            per_ip_interval: Duration::from_secs(60),
            ..limits()
        });
        let _outgoing = policy
            .reserve_outgoing(&peer(), PeerTrust::Unpaired)
            .expect("the outbound slot is admitted");
        assert!(
            policy
                .reserve_incoming(address(1), &peer(), PeerTrust::Unpaired)
                .is_ok(),
            "the reciprocal accept is not rate limited by our own dial"
        );
    }

    #[test]
    fn pinned_peer_allows_bounded_burst_of_two_inside_rate_window() {
        let policy = LinkPolicy::new(LinkLimits {
            per_ip_interval: Duration::from_secs(60),
            ..limits()
        });
        let pin = Fingerprint::of_certificate(b"paired-phone-cert");
        assert!(policy
            .reserve_incoming(address(1), &peer(), PeerTrust::Pinned(pin))
            .is_ok());
        assert!(
            policy
                .reserve_incoming(address(1), &peer(), PeerTrust::Pinned(pin))
                .is_ok(),
            "second rapid reconnect for a pinned peer must be admitted"
        );
        assert!(
            matches!(
                policy.reserve_incoming(address(1), &peer(), PeerTrust::Pinned(pin)),
                Err(NetError::Admission(_))
            ),
            "third attempt inside the window must still be rate-limited"
        );
    }

    #[test]
    fn rate_limit_table_evicts_the_oldest_entry() {
        let policy = LinkPolicy::new(LinkLimits {
            per_ip_interval: Duration::from_secs(60),
            rate_limit_entries: 2,
            ..limits()
        });
        assert!(policy
            .reserve_incoming(address(1), &peer(), PeerTrust::Unpaired)
            .is_ok());
        assert!(policy
            .reserve_incoming(address(2), &peer(), PeerTrust::Unpaired)
            .is_ok());
        assert!(policy
            .reserve_incoming(address(3), &peer(), PeerTrust::Unpaired)
            .is_ok());
        assert_eq!(policy.lock().inbound.len(), 2, "the table is capped");
        assert!(
            policy
                .reserve_incoming(address(1), &peer(), PeerTrust::Unpaired)
                .is_ok(),
            "the evicted address is no longer rate limited"
        );
    }

    #[test]
    fn peer_scheduler_enforces_ttl_backoff_and_stale_active_redial_deterministically() {
        let id = peer();
        let addr1 = SocketAddr::new(address(10), 1716);
        let addr2 = SocketAddr::new(address(10), 1717);
        let empty = HashSet::new();
        let t0 = Instant::now();
        let mut sched = PeerScheduler::new(4, Duration::from_secs(10));

        assert_eq!(
            sched.consider_peer(&id, addr1, None, &empty, false, t0),
            DialDecision::Dial(addr1)
        );

        sched.record_dial_failure(&id, true, t0);
        assert_eq!(
            sched.consider_peer(
                &id,
                addr1,
                None,
                &empty,
                false,
                t0 + Duration::from_millis(900)
            ),
            DialDecision::Skip
        );
        assert_eq!(
            sched.consider_peer(&id, addr1, None, &empty, false, t0 + Duration::from_secs(1)),
            DialDecision::Dial(addr1)
        );
        sched.record_dial_success(&id, t0 + Duration::from_secs(1));

        let mut active_set = HashSet::new();
        active_set.insert(id.clone());
        let fresh_active = ActiveLinkProbe {
            paired: true,
            remote_addr: addr1,
            announced_tcp_port: Some(1716),
            last_inbound: t0 + Duration::from_secs(10),
            last_redial_probe: None,
        };
        assert_eq!(
            sched.consider_peer(
                &id,
                addr1,
                Some(fresh_active),
                &active_set,
                false,
                t0 + Duration::from_secs(20),
            ),
            DialDecision::Skip
        );
        assert_eq!(
            sched.consider_peer(
                &id,
                addr2,
                Some(fresh_active),
                &active_set,
                false,
                t0 + Duration::from_secs(20),
            ),
            DialDecision::ProbeActive {
                addr: addr2,
                endpoint_changed: true,
            }
        );
        assert_eq!(
            sched.consider_peer(
                &id,
                addr1,
                Some(fresh_active),
                &active_set,
                false,
                t0 + Duration::from_secs(35),
            ),
            DialDecision::ProbeActive {
                addr: addr1,
                endpoint_changed: false,
            }
        );
        let cooling = ActiveLinkProbe {
            last_redial_probe: Some(t0 + Duration::from_secs(35)),
            ..fresh_active
        };
        assert_eq!(
            sched.consider_peer(
                &id,
                addr1,
                Some(cooling),
                &active_set,
                false,
                t0 + Duration::from_secs(45),
            ),
            DialDecision::Skip
        );
        let unpaired_active = ActiveLinkProbe {
            paired: false,
            ..fresh_active
        };
        assert_eq!(
            sched.consider_peer(
                &id,
                addr2,
                Some(unpaired_active),
                &active_set,
                false,
                t0 + Duration::from_secs(50),
            ),
            DialDecision::Skip
        );

        sched.expire_idle(&empty, t0 + Duration::from_secs(12));
        assert_eq!(sched.known_port(&id), None);
    }
}
