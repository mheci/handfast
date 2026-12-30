//! Per-peer lifecycle table owning active sessions, pending unpaired links,
//! protocol pairing state machines, and open pairing prompts.

use std::collections::{HashMap, VecDeque};

use handfast_net::{LinkHandle, PairingSession, PendingLink};
use handfast_proto::{DeviceId, Packet};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::control::{ControlResponse, PairingSummary};
use crate::pairing::PairingDecision;
use crate::session::DeviceSession;

/// Pending packets held for a link that is still pairing.
const PENDING_QUEUE: usize = 32;

pub(crate) struct PendingPrompt {
    pub(crate) token: u64,
    pub(crate) summary: PairingSummary,
    pub(crate) cancel: oneshot::Sender<()>,
    /// Taken by the first decision, so a second command cannot answer twice.
    pub(crate) decision: Option<oneshot::Sender<PairingDecision>>,
}

enum PeerLinkState {
    /// Authenticated unpaired link waiting for pairing approval.
    Pending(Box<PendingLink>),
    /// Authenticated paired link with an active device session.
    Paired {
        session: DeviceSession,
        link: LinkHandle,
    },
}

struct PeerSlot {
    link_state: Option<PeerLinkState>,
    pairing: PairingSession,
    prompt: Option<PendingPrompt>,
}

impl PeerSlot {
    fn new(paired: bool) -> Self {
        Self {
            link_state: None,
            pairing: PairingSession::with_paired(paired),
            prompt: None,
        }
    }

    fn is_empty(&self) -> bool {
        self.link_state.is_none() && self.prompt.is_none()
    }
}

/// Cohesive per-peer lifecycle table owning active sessions, pending unpaired
/// links, protocol pairing state machines, and open pairing prompts.
#[derive(Default)]
pub(crate) struct PeerRegistry {
    slots: HashMap<DeviceId, PeerSlot>,
    next_prompt: u64,
}

impl PeerRegistry {
    pub(crate) fn stop_session(&mut self, device_id: &DeviceId, reason: &str) {
        if let Some(slot) = self.slots.get_mut(device_id) {
            if matches!(slot.link_state, Some(PeerLinkState::Paired { .. })) {
                if let Some(PeerLinkState::Paired { session, .. }) = slot.link_state.take() {
                    session.handle().stop(reason.to_string());
                }
            }
        }
    }

    pub(crate) fn install_paired(
        &mut self,
        device_id: DeviceId,
        session: DeviceSession,
        link: LinkHandle,
        queued: VecDeque<Packet>,
    ) {
        self.stop_session(&device_id, "replaced");
        for packet in queued {
            session.deliver(packet);
        }
        let slot = self
            .slots
            .entry(device_id)
            .or_insert_with(|| PeerSlot::new(true));
        slot.pairing = PairingSession::with_paired(true);
        slot.link_state = Some(PeerLinkState::Paired { session, link });
    }

    pub(crate) fn install_pending(&mut self, pending: PendingLink) {
        let device_id = pending.peer.device_id.clone();
        self.stop_session(&device_id, "replaced");
        let slot = self
            .slots
            .entry(device_id)
            .or_insert_with(|| PeerSlot::new(false));
        slot.pairing = PairingSession::with_paired(false);
        slot.link_state = Some(PeerLinkState::Pending(Box::new(pending)));
    }

    pub(crate) fn pending(&self, device_id: &DeviceId) -> Option<&PendingLink> {
        match self.slots.get(device_id)?.link_state.as_ref()? {
            PeerLinkState::Pending(pending) => Some(pending),
            PeerLinkState::Paired { .. } => None,
        }
    }

    pub(crate) fn take_pending(&mut self, device_id: &DeviceId) -> Option<PendingLink> {
        let slot = self.slots.get_mut(device_id)?;
        if matches!(slot.link_state, Some(PeerLinkState::Pending(_))) {
            let Some(PeerLinkState::Pending(pending)) = slot.link_state.take() else {
                unreachable!();
            };
            Some(*pending)
        } else {
            None
        }
    }

    pub(crate) fn reset_unpaired(&mut self, device_id: DeviceId) {
        let slot = self
            .slots
            .entry(device_id)
            .or_insert_with(|| PeerSlot::new(false));
        slot.pairing = PairingSession::with_paired(false);
    }

    pub(crate) fn session(&self, device_id: &DeviceId) -> Option<&DeviceSession> {
        match self.slots.get(device_id)?.link_state.as_ref()? {
            PeerLinkState::Paired { session, .. } => Some(session),
            PeerLinkState::Pending(_) => None,
        }
    }

    pub(crate) fn has_session(&self, device_id: &DeviceId) -> bool {
        self.session(device_id).is_some()
    }

    pub(crate) fn has_sessions(&self) -> bool {
        self.slots
            .values()
            .any(|slot| matches!(slot.link_state, Some(PeerLinkState::Paired { .. })))
    }

    pub(crate) fn sorted_session_ids(&self) -> Vec<DeviceId> {
        let mut ids: Vec<DeviceId> = self
            .slots
            .iter()
            .filter(|(_, slot)| matches!(slot.link_state, Some(PeerLinkState::Paired { .. })))
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        ids
    }

    pub(crate) fn session_telemetry_revision_sum(&self) -> u64 {
        self.slots
            .values()
            .filter_map(|slot| match slot.link_state.as_ref() {
                Some(PeerLinkState::Paired { session, .. }) => {
                    Some(session.handle().telemetry_revision())
                }
                _ => None,
            })
            .fold(0u64, u64::wrapping_add)
    }

    pub(crate) fn active_link(&self, device_id: &DeviceId) -> Option<LinkHandle> {
        match self.slots.get(device_id)?.link_state.as_ref()? {
            PeerLinkState::Paired { link, .. } => Some(link.clone()),
            PeerLinkState::Pending(pending) => Some(pending.link.clone()),
        }
    }

    pub(crate) fn pairing_mut(
        &mut self,
        device_id: &DeviceId,
        default_paired: bool,
    ) -> &mut PairingSession {
        &mut self
            .slots
            .entry(device_id.clone())
            .or_insert_with(|| PeerSlot::new(default_paired))
            .pairing
    }

    pub(crate) fn reject_pairing_if_present(&mut self, device_id: &DeviceId) {
        if let Some(slot) = self.slots.get_mut(device_id) {
            let _ = slot.pairing.reject();
        }
    }

    pub(crate) fn queue_pending(&mut self, device_id: &DeviceId, packet: Packet) -> bool {
        let Some(slot) = self.slots.get_mut(device_id) else {
            return false;
        };
        let Some(PeerLinkState::Pending(link)) = slot.link_state.as_mut() else {
            return false;
        };
        if link.queued.len() < PENDING_QUEUE {
            link.queued.push_back(packet);
        } else {
            tracing::debug!(%device_id, "dropping a packet for a full pending queue");
        }
        true
    }

    pub(crate) fn deliver_or_queue(&mut self, device_id: &DeviceId, packet: Packet) -> bool {
        if let Some(session) = self.session(device_id) {
            session.deliver(packet);
            true
        } else {
            self.queue_pending(device_id, packet)
        }
    }

    pub(crate) fn has_prompt(&self, device_id: &DeviceId) -> bool {
        self.slots
            .get(device_id)
            .is_some_and(|slot| slot.prompt.is_some())
    }

    pub(crate) fn open_prompt(
        &mut self,
        device_id: DeviceId,
        summary: PairingSummary,
    ) -> (
        u64,
        oneshot::Receiver<()>,
        oneshot::Receiver<PairingDecision>,
    ) {
        let token = self.next_prompt;
        self.next_prompt = self.next_prompt.wrapping_add(1);
        let (cancel, cancel_rx) = oneshot::channel();
        let (decision, decision_rx) = oneshot::channel();
        let slot = self
            .slots
            .entry(device_id)
            .or_insert_with(|| PeerSlot::new(false));
        slot.prompt = Some(PendingPrompt {
            token,
            summary,
            cancel,
            decision: Some(decision),
        });
        (token, cancel_rx, decision_rx)
    }

    pub(crate) fn cancel_prompt(&mut self, device_id: &DeviceId) -> bool {
        let (cancelled, remove_slot) = if let Some(slot) = self.slots.get_mut(device_id) {
            let cancelled = if let Some(prompt) = slot.prompt.take() {
                let _ = prompt.cancel.send(());
                true
            } else {
                false
            };
            (cancelled, slot.is_empty())
        } else {
            (false, false)
        };
        if remove_slot {
            self.slots.remove(device_id);
        }
        cancelled
    }

    pub(crate) fn take_prompt(&mut self, device_id: &DeviceId, token: u64) -> bool {
        let Some(slot) = self.slots.get_mut(device_id) else {
            return false;
        };
        let Some(prompt) = slot.prompt.as_ref() else {
            return false;
        };
        if prompt.token != token {
            tracing::debug!(%device_id, "ignoring a stale pairing outcome");
            return false;
        }
        slot.prompt = None;
        if slot.is_empty() {
            self.slots.remove(device_id);
        }
        true
    }

    pub(crate) fn decide_prompt(
        &mut self,
        device_id: &DeviceId,
        accept: bool,
        fingerprint: &str,
    ) -> ControlResponse {
        let Some(prompt) = self
            .slots
            .get_mut(device_id)
            .and_then(|slot| slot.prompt.as_mut())
        else {
            return ControlResponse::Err {
                message: format!("no pairing request from {device_id}"),
            };
        };
        if prompt.summary.fingerprint != fingerprint {
            return ControlResponse::Err {
                message: "the pairing request changed; refresh and decide again".to_string(),
            };
        }
        let Some(decision_tx) = prompt.decision.take() else {
            return ControlResponse::Err {
                message: format!("the pairing request from {device_id} is already answered"),
            };
        };
        let decision = if accept {
            PairingDecision::Accept
        } else {
            PairingDecision::Reject
        };
        let Ok(()) = decision_tx.send(decision) else {
            return ControlResponse::Err {
                message: format!("the pairing request from {device_id} is no longer open"),
            };
        };
        ControlResponse::Decided
    }

    pub(crate) fn pending_pairings(&self) -> Vec<PairingSummary> {
        let mut list: Vec<PairingSummary> = self
            .slots
            .values()
            .filter_map(|slot| slot.prompt.as_ref().map(|prompt| prompt.summary.clone()))
            .collect();
        list.sort_by(|left, right| left.device_id.as_str().cmp(right.device_id.as_str()));
        list
    }

    pub(crate) fn remove_peer(&mut self, device_id: &DeviceId, reason: &str) {
        if let Some(slot) = self.slots.remove(device_id) {
            if let Some(PeerLinkState::Paired { session, .. }) = slot.link_state {
                session.handle().stop(reason.to_string());
            }
            if let Some(prompt) = slot.prompt {
                let _ = prompt.cancel.send(());
            }
        }
    }

    pub(crate) fn shutdown_all(self) -> Vec<JoinHandle<()>> {
        let mut session_tasks = Vec::new();
        for (_, slot) in self.slots {
            if let Some(PeerLinkState::Paired { session, .. }) = slot.link_state {
                session.handle().stop("daemon shutting down".to_string());
                session_tasks.push(session.into_task());
            }
            if let Some(prompt) = slot.prompt {
                let _ = prompt.cancel.send(());
            }
        }
        session_tasks
    }

    #[cfg(test)]
    pub(crate) fn has_pending(&self, device_id: &DeviceId) -> bool {
        self.pending(device_id).is_some()
    }

    #[cfg(test)]
    pub(crate) fn has_any_prompts(&self) -> bool {
        self.slots.values().any(|slot| slot.prompt.is_some())
    }

    #[cfg(test)]
    pub(crate) fn prompt_summary(&self, device_id: &DeviceId) -> Option<&PairingSummary> {
        self.slots
            .get(device_id)
            .and_then(|slot| slot.prompt.as_ref())
            .map(|prompt| &prompt.summary)
    }

    #[cfg(test)]
    pub(crate) fn insert_prompt_for_test(&mut self, device_id: DeviceId, prompt: PendingPrompt) {
        let slot = self
            .slots
            .entry(device_id)
            .or_insert_with(|| PeerSlot::new(false));
        slot.prompt = Some(prompt);
    }

    #[cfg(test)]
    pub(crate) fn take_session_for_test(&mut self, device_id: &DeviceId) -> Option<DeviceSession> {
        let slot = self.slots.get_mut(device_id)?;
        if matches!(slot.link_state, Some(PeerLinkState::Paired { .. })) {
            let Some(PeerLinkState::Paired { session, .. }) = slot.link_state.take() else {
                unreachable!();
            };
            if slot.is_empty() {
                self.slots.remove(device_id);
            }
            Some(session)
        } else {
            None
        }
    }
}
