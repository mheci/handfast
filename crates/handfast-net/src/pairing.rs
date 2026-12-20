//! Pairing state machine.
//!
//! The daemon owns the user-facing prompt. This type tracks protocol v7 and v8
//! state, clock-skew enforcement and the 30-second request convention.

use std::time::{SystemTime, UNIX_EPOCH};

use handfast_proto::{Packet, PairingRequest, PROTOCOL_VERSION};

use crate::error::{NetError, Result};
use crate::identity::{verification_key, PeerCertificate, TlsIdentity};

/// Protocol pairing timeout in seconds.
pub const PAIRING_TIMEOUT_SECS: i64 = 30;

/// Allowed clock difference between peers, in seconds (30 minutes, matching
/// upstream `ALLOWED_TIMESTAMP_TIME_DIFFERENCE_SECONDS` in `kdeconnect-kde` and
/// `kdeconnect-android`).
pub const MAX_CLOCK_SKEW_SECS: i64 = 1_800;

/// Pairing state for one device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingState {
    /// Not paired.
    Unpaired,
    /// A request is waiting for a user decision.
    Requested {
        /// Request timestamp in seconds since the Unix epoch.
        timestamp: i64,
    },
    /// Pairing is complete.
    Paired,
}

/// What the caller should surface after an inbound pairing packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingAction {
    /// Show a pairing prompt.
    RequestReceived,
    /// The peer accepted our request.
    Accepted,
    /// The peer rejected or unpaired.
    Rejected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingOrigin {
    /// This device initiated the pairing request.
    Local,
    /// The remote peer initiated the pairing request.
    Peer {
        /// `true` when a protocol v7 peer sent `{"pair": true}` with no timestamp.
        v7_without_timestamp: bool,
    },
}

/// Pure pairing state machine supporting KDE Connect protocol v7 and v8.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PairingSession {
    state: PairingState,
    origin: Option<PendingOrigin>,
    /// Local Unix timestamp (seconds) when an inbound request was accepted into
    /// `Requested`, so clock skew within `MAX_CLOCK_SKEW_SECS` still gets a full
    /// `PAIRING_TIMEOUT_SECS` prompt window.
    received_at_secs: Option<i64>,
}

impl Default for PairingSession {
    fn default() -> Self {
        Self::new()
    }
}

impl PairingSession {
    /// Start unpaired.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: PairingState::Unpaired,
            origin: None,
            received_at_secs: None,
        }
    }

    /// Construct a session initialized to an existing paired or unpaired state.
    #[must_use]
    pub const fn with_paired(paired: bool) -> Self {
        Self {
            state: if paired {
                PairingState::Paired
            } else {
                PairingState::Unpaired
            },
            origin: None,
            received_at_secs: None,
        }
    }

    /// Current state.
    #[must_use]
    pub const fn state(&self) -> PairingState {
        self.state
    }

    /// Protocol v8 pairing timestamp for `verificationKey` derivation, if a
    /// timestamped request is currently pending. Returns `None` when not
    /// pending or when the pending request came from a protocol v7 peer without
    /// a timestamp.
    #[must_use]
    pub const fn pending_timestamp(&self) -> Option<i64> {
        match (self.state, self.origin) {
            (
                PairingState::Requested { .. },
                Some(PendingOrigin::Peer {
                    v7_without_timestamp: true,
                }),
            ) => None,
            (PairingState::Requested { timestamp }, _) => Some(timestamp),
            _ => None,
        }
    }

    /// Compute the 8-character uppercase hex `verificationKey` for an active
    /// pairing request, or `None` if no pairing request is in progress.
    #[must_use]
    pub fn verification_key(&self, local: &TlsIdentity, peer: &PeerCertificate) -> Option<String> {
        if !matches!(self.state, PairingState::Requested { .. }) {
            return None;
        }
        Some(verification_key(
            local.spki_der(),
            peer.spki_der(),
            self.pending_timestamp(),
        ))
    }

    /// Start a pairing request from this side with an explicit Unix-seconds
    /// timestamp.
    ///
    /// # Errors
    ///
    /// Fails if already paired.
    pub fn request(&mut self, timestamp: i64) -> Result<PairingRequest> {
        if self.state == PairingState::Paired {
            return Err(NetError::Pairing("device is already paired".to_string()));
        }
        if timestamp < 0 {
            return Err(NetError::Pairing(
                "pairing timestamp cannot be negative".to_string(),
            ));
        }
        self.state = PairingState::Requested { timestamp };
        self.origin = Some(PendingOrigin::Local);
        self.received_at_secs = None;
        Ok(PairingRequest::request(timestamp))
    }

    /// Start a pairing request from this side stamped with the current Unix
    /// clock in seconds.
    ///
    /// # Errors
    ///
    /// Fails if already paired.
    pub fn request_now(&mut self) -> Result<PairingRequest> {
        self.request(unix_now())
    }

    /// Start a pairing request and encode it as a `kdeconnect.pair` wire packet.
    ///
    /// # Errors
    ///
    /// Fails if already paired or if packet construction fails.
    pub fn request_packet(&mut self, timestamp: i64) -> Result<Packet> {
        Ok(self.request(timestamp)?.to_packet()?)
    }

    /// Start a pairing request stamped with the current Unix clock and encode
    /// it as a `kdeconnect.pair` wire packet.
    ///
    /// # Errors
    ///
    /// Fails if already paired or if packet construction fails.
    pub fn request_now_packet(&mut self) -> Result<Packet> {
        Ok(self.request_now()?.to_packet()?)
    }

    /// Accept the pending request.
    ///
    /// # Errors
    ///
    /// Fails when there is no pending request.
    pub fn accept(&mut self) -> Result<PairingRequest> {
        if !matches!(self.state, PairingState::Requested { .. }) {
            return Err(NetError::Pairing(
                "no pairing request to accept".to_string(),
            ));
        }
        self.state = PairingState::Paired;
        self.origin = None;
        self.received_at_secs = None;
        Ok(PairingRequest::accept())
    }

    /// Accept the pending request and encode the acceptance as a
    /// `kdeconnect.pair` wire packet.
    ///
    /// # Errors
    ///
    /// Fails when there is no pending request.
    pub fn accept_packet(&mut self) -> Result<Packet> {
        Ok(self.accept()?.to_packet()?)
    }

    /// Reject the pending request or leave a paired state.
    #[must_use]
    pub fn reject(&mut self) -> PairingRequest {
        self.clear_to_unpaired();
        PairingRequest::reject()
    }

    /// Unpair from a paired peer (or cancel a pending request) and return the
    /// outbound `{"pair": false}` request.
    #[must_use]
    pub fn unpair(&mut self) -> PairingRequest {
        self.clear_to_unpaired()
    }

    /// Unpair (or reject/cancel) and encode `kdeconnect.pair {"pair": false}`.
    ///
    /// # Errors
    ///
    /// Fails only if packet construction fails.
    pub fn unpair_packet(&mut self) -> Result<Packet> {
        Ok(self.unpair().to_packet()?)
    }

    fn clear_to_unpaired(&mut self) -> PairingRequest {
        self.state = PairingState::Unpaired;
        self.origin = None;
        self.received_at_secs = None;
        PairingRequest::unpair()
    }

    /// Whether the pending request has exceeded the 30-second convention.
    #[must_use]
    pub fn is_expired(&self, now_secs: i64) -> bool {
        let PairingState::Requested { timestamp } = self.state else {
            return false;
        };
        if let Some(received_at) = self.received_at_secs {
            return now_secs < received_at
                || now_secs.saturating_sub(received_at) > PAIRING_TIMEOUT_SECS;
        }
        timestamp > now_secs.saturating_add(MAX_CLOCK_SKEW_SECS)
            || now_secs.saturating_sub(timestamp) > PAIRING_TIMEOUT_SECS
    }

    /// Apply an inbound pairing packet from a protocol v8 peer using the
    /// current clock.
    ///
    /// # Errors
    ///
    /// Fails when a peer accepts without a pending local request, or when a
    /// request timestamp is outside the allowed clock skew.
    pub fn handle(&mut self, request: &PairingRequest) -> Result<Option<PairingAction>> {
        self.handle_for_version(request, PROTOCOL_VERSION)
    }

    /// Apply an inbound pairing packet for an explicit peer protocol version
    /// (`7` or `8`) using the current clock.
    ///
    /// # Errors
    ///
    /// Fails on an unsolicited v8 accept or out-of-skew timestamp.
    pub fn handle_for_version(
        &mut self,
        request: &PairingRequest,
        peer_protocol_version: u8,
    ) -> Result<Option<PairingAction>> {
        self.handle_at_for_version(request, peer_protocol_version, unix_now())
    }

    /// Apply an inbound pairing packet from a protocol v8 peer with an explicit
    /// clock.
    ///
    /// # Errors
    ///
    /// Fails when a peer accepts without a pending local request, or when a
    /// request timestamp is outside the allowed clock skew.
    pub fn handle_at(
        &mut self,
        request: &PairingRequest,
        now_secs: i64,
    ) -> Result<Option<PairingAction>> {
        self.handle_at_for_version(request, PROTOCOL_VERSION, now_secs)
    }

    /// Apply an inbound pairing packet for an explicit peer protocol version
    /// (`7` or `8`) and explicit Unix-seconds clock.
    ///
    /// # Errors
    ///
    /// Fails when a protocol v8 peer sends `pair: true` without a timestamp
    /// when no local request is pending, when a peer attempts to accept its own
    /// inbound request, or when a request timestamp exceeds
    /// [`MAX_CLOCK_SKEW_SECS`].
    pub fn handle_at_for_version(
        &mut self,
        request: &PairingRequest,
        peer_protocol_version: u8,
        now_secs: i64,
    ) -> Result<Option<PairingAction>> {
        // `pair: false` is ALWAYS cancel/reject/unpair — never a pair request.
        if !request.pair {
            let _ = self.clear_to_unpaired();
            return Ok(Some(PairingAction::Rejected));
        }

        // Expire any stale pending request before evaluating the inbound packet.
        let expired_local = self.origin == Some(PendingOrigin::Local) && self.is_expired(now_secs);
        if self.is_expired(now_secs) {
            let _ = self.clear_to_unpaired();
        }

        // If we initiated an active local request, `pair: true` from the peer
        // completes pairing.
        if self.origin == Some(PendingOrigin::Local) {
            self.state = PairingState::Paired;
            self.origin = None;
            self.received_at_secs = None;
            return Ok(Some(PairingAction::Accepted));
        }

        // If the peer already has an active inbound request waiting on our
        // user prompt, ignore duplicate requests and reject self-acceptance.
        if matches!(self.origin, Some(PendingOrigin::Peer { .. })) {
            if request.timestamp.is_none() && peer_protocol_version >= PROTOCOL_VERSION {
                return Err(NetError::Pairing(
                    "peer sent pairing accept while its own request is pending".to_string(),
                ));
            }
            return Ok(None);
        }

        if let Some(timestamp) = request.timestamp {
            if self.state == PairingState::Paired {
                return Ok(None);
            }
            if timestamp < 0 || now_secs < 0 {
                return Err(NetError::Pairing(
                    "pairing timestamp cannot be negative".to_string(),
                ));
            }
            let skew = (i128::from(timestamp) - i128::from(now_secs)).abs();
            if skew > i128::from(MAX_CLOCK_SKEW_SECS) {
                return Err(NetError::Pairing(
                    "pairing timestamp outside allowed clock skew".to_string(),
                ));
            }
            self.state = PairingState::Requested { timestamp };
            self.origin = Some(PendingOrigin::Peer {
                v7_without_timestamp: false,
            });
            self.received_at_secs = Some(now_secs);
            return Ok(Some(PairingAction::RequestReceived));
        }

        match self.state {
            PairingState::Paired => Ok(None),
            PairingState::Unpaired => {
                if expired_local {
                    return Err(NetError::Pairing(
                        "local pairing request expired before peer accepted".to_string(),
                    ));
                }
                if peer_protocol_version < PROTOCOL_VERSION {
                    if now_secs < 0 {
                        return Err(NetError::Pairing(
                            "pairing timestamp cannot be negative".to_string(),
                        ));
                    }
                    self.state = PairingState::Requested {
                        timestamp: now_secs,
                    };
                    self.origin = Some(PendingOrigin::Peer {
                        v7_without_timestamp: true,
                    });
                    self.received_at_secs = Some(now_secs);
                    return Ok(Some(PairingAction::RequestReceived));
                }
                Err(NetError::Pairing(
                    "peer accepted pairing without a local request".to_string(),
                ))
            }
            PairingState::Requested { .. } => {
                self.state = PairingState::Paired;
                self.origin = None;
                self.received_at_secs = None;
                Ok(Some(PairingAction::Accepted))
            }
        }
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use handfast_proto::DeviceId;

    #[test]
    fn local_request_then_accept() {
        let mut session = PairingSession::new();
        let request = session.request(100).unwrap();
        assert!(request.is_request());
        assert_eq!(session.state(), PairingState::Requested { timestamp: 100 });
        assert_eq!(
            session.handle_at(&PairingRequest::accept(), 110).unwrap(),
            Some(PairingAction::Accepted)
        );
        assert_eq!(session.state(), PairingState::Paired);
    }

    #[test]
    fn local_request_expires_before_late_accept() {
        let mut session = PairingSession::new();
        session.request(100).unwrap();
        assert!(session.handle_at(&PairingRequest::accept(), 131).is_err());
        assert_eq!(session.state(), PairingState::Unpaired);
    }

    #[test]
    fn inbound_request_then_local_accept() {
        let mut session = PairingSession::new();
        let action = session
            .handle_at(&PairingRequest::request(200), 200)
            .unwrap()
            .unwrap();
        assert_eq!(action, PairingAction::RequestReceived);
        assert_eq!(session.pending_timestamp(), Some(200));
        session.accept().unwrap();
        assert_eq!(session.state(), PairingState::Paired);
    }

    #[test]
    fn inbound_peer_cannot_self_accept_its_own_v8_request() {
        let mut session = PairingSession::new();
        session
            .handle_at(&PairingRequest::request(200), 200)
            .unwrap();
        assert!(session.handle_at(&PairingRequest::accept(), 205).is_err());
        assert_eq!(session.state(), PairingState::Requested { timestamp: 200 });
    }

    #[test]
    fn clock_skewed_peer_within_thirty_minutes_gets_full_thirty_second_window() {
        let mut session = PairingSession::new();
        // Peer clock is 10 minutes behind ours (within 30-min skew).
        let action = session
            .handle_at(&PairingRequest::request(400), 1_000)
            .unwrap();
        assert_eq!(action, Some(PairingAction::RequestReceived));
        assert!(!session.is_expired(1_030));
        assert!(session.is_expired(1_031));
    }

    #[test]
    fn protocol_v7_inbound_request_without_timestamp_is_accepted_and_uses_v7_sas() {
        let local = TlsIdentity::generate(DeviceId::generate()).unwrap();
        let peer_tls = TlsIdentity::generate(DeviceId::generate()).unwrap();
        let peer_cert = PeerCertificate::parse(peer_tls.cert_der()).unwrap();

        let mut session = PairingSession::new();
        let action = session
            .handle_at_for_version(&PairingRequest::accept(), 7, 500)
            .unwrap();
        assert_eq!(action, Some(PairingAction::RequestReceived));
        assert_eq!(session.pending_timestamp(), None);
        assert_eq!(
            session.verification_key(&local, &peer_cert),
            Some(verification_key(
                local.spki_der(),
                peer_cert.spki_der(),
                None
            ))
        );
    }

    #[test]
    fn pair_false_never_prompts_and_always_cancels_or_unpairs() {
        let mut unpaired = PairingSession::new();
        assert_eq!(
            unpaired.handle_at(&PairingRequest::reject(), 100).unwrap(),
            Some(PairingAction::Rejected)
        );
        assert_eq!(unpaired.state(), PairingState::Unpaired);

        let mut paired = PairingSession::with_paired(true);
        assert_eq!(paired.state(), PairingState::Paired);
        assert_eq!(
            paired.handle_at(&PairingRequest::unpair(), 100).unwrap(),
            Some(PairingAction::Rejected)
        );
        assert_eq!(paired.state(), PairingState::Unpaired);
    }

    #[test]
    fn outbound_request_and_unpair_packet_builders_match_wire_contract() {
        let mut session = PairingSession::new();
        let req_pkt = session.request_packet(1_700_000_000).unwrap();
        assert_eq!(req_pkt.ptype, handfast_proto::types::PAIR);
        assert_eq!(req_pkt.body["pair"], serde_json::json!(true));
        assert_eq!(req_pkt.body["timestamp"], serde_json::json!(1_700_000_000));

        let unpair_pkt = session.unpair_packet().unwrap();
        assert_eq!(unpair_pkt.ptype, handfast_proto::types::PAIR);
        assert_eq!(unpair_pkt.body["pair"], serde_json::json!(false));
        assert!(!unpair_pkt.body.contains_key("timestamp"));
        assert_eq!(session.state(), PairingState::Unpaired);
    }

    #[test]
    fn future_timestamp_is_rejected() {
        let mut session = PairingSession::new();
        assert!(session
            .handle_at(&PairingRequest::request(i64::MAX), 1_000)
            .is_err());
        assert_eq!(session.state(), PairingState::Unpaired);
    }

    #[test]
    fn paired_peer_cannot_reset_to_requested() {
        let mut session = PairingSession::new();
        session.request(1_000).unwrap();
        session.handle_at(&PairingRequest::accept(), 1_000).unwrap();
        assert_eq!(session.state(), PairingState::Paired);

        let action = session
            .handle_at(&PairingRequest::request(1_001), 1_001)
            .unwrap();
        assert_eq!(action, None);
        assert_eq!(session.state(), PairingState::Paired);
    }

    #[test]
    fn reject_unpairs() {
        let mut session = PairingSession::new();
        session.request(1).unwrap();
        let _ = session.reject();
        assert_eq!(session.state(), PairingState::Unpaired);
        assert_eq!(
            session.handle(&PairingRequest::reject()).unwrap(),
            Some(PairingAction::Rejected)
        );
    }

    #[test]
    fn unsolicited_accept_is_rejected() {
        let mut session = PairingSession::new();
        assert!(session.handle(&PairingRequest::accept()).is_err());
    }

    #[test]
    fn request_expires_after_thirty_seconds() {
        let mut session = PairingSession::new();
        session.request(1_000).unwrap();
        assert!(!session.is_expired(1_030));
        assert!(session.is_expired(1_031));
    }

    #[test]
    fn pairing_while_paired_is_rejected() {
        let mut session = PairingSession::new();
        session.request(1).unwrap();
        session.accept().unwrap();
        assert!(session.request(2).is_err());
    }
}
