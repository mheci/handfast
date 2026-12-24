//! Inbound and outbound Payload Transfer scheduling, eager TCP connect
//! queuing, progress throttling, and cancellation for one paired Device Session.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use handfast_desktop::{Files, IncomingRequest, OutgoingFile};
use handfast_net::{
    LinkHandle, PayloadError, PayloadPeer, PayloadService, PayloadSource, PendingPayload,
    TransferOutcome,
};
use handfast_proto::{file_request, DeviceId, PayloadSize, ShareFile};
use handfast_runtime::{PluginEvent, Transfer};
use tokio::sync::{mpsc, oneshot};
use tokio::task::{AbortHandle, JoinError, JoinSet};

use crate::session::{emit, emit_progress, DaemonEvent, TransferError};

/// Progress updates buffered between the payload service and the event sender.
const PROGRESS_QUEUE: usize = 8;

/// Minimum interval between progress events for one transfer.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(500);

/// Byte step that also releases a progress event.
const PROGRESS_BYTES: u64 = 4 * 1024 * 1024;

/// Payload and file adapters for the inbound transfer runner.
pub(crate) struct TransferDeps {
    pub(crate) peer: PayloadPeer,
    pub(crate) files: Arc<dyn Files>,
    pub(crate) payloads: Arc<PayloadService>,
    pub(crate) max_queued_receives: usize,
    #[cfg(test)]
    pub(crate) connects: Arc<AtomicUsize>,
}

/// The result of one eager connect task.
type ConnectResult = (u64, Result<PendingPayload, PayloadError>);

/// The join outcome of one eager connect task.
type ConnectJoin = Result<ConnectResult, JoinError>;

/// Completion event produced by [`TransferRunner::next_completion`].
pub(crate) enum TransferCompletion {
    Receive(Option<Result<(), JoinError>>),
    Connect(Option<Box<ConnectJoin>>),
    Send(Option<Result<u64, JoinError>>),
}

/// One queued receive. Only the front slot may start.
enum Slot {
    /// An empty file, or a file whose eager connect is not spawned yet.
    Queued { id: u64, intent: Transfer },
    /// A raw TCP connection is being dialed.
    Connecting { id: u64, intent: Transfer },
    /// The raw TCP connection is held until the front slot starts.
    Ready {
        id: u64,
        intent: Transfer,
        pending: Box<PendingPayload>,
    },
}

impl Slot {
    fn id(&self) -> u64 {
        match self {
            Self::Queued { id, .. } | Self::Connecting { id, .. } | Self::Ready { id, .. } => *id,
        }
    }
}

/// The one active receive for a peer.
struct ActiveReceive {
    id: u64,
    cancel: Option<oneshot::Sender<()>>,
}

/// Inbound and outbound share transfer state for one peer.
///
/// Slots are ordered by transfer id. Every non-empty slot dials raw TCP at
/// enqueue; the TLS handshake and the temp file wait for the front slot.
pub(crate) struct TransferRunner {
    peer: PayloadPeer,
    files: Arc<dyn Files>,
    payloads: Arc<PayloadService>,
    events: mpsc::Sender<DaemonEvent>,
    active: Option<ActiveReceive>,
    slots: VecDeque<Slot>,
    receives: JoinSet<()>,
    connects: JoinSet<ConnectResult>,
    connect_aborts: HashMap<u64, AbortHandle>,
    sends: JoinSet<u64>,
    send_cancels: HashMap<u64, oneshot::Sender<()>>,
    next_id: u64,
    max_queued_receives: usize,
    #[cfg(test)]
    connects_completed: Arc<AtomicUsize>,
}

impl TransferRunner {
    pub(crate) fn new(deps: TransferDeps, events: mpsc::Sender<DaemonEvent>) -> Self {
        #[cfg(test)]
        let connects_completed = Arc::clone(&deps.connects);
        let TransferDeps {
            peer,
            files,
            payloads,
            max_queued_receives,
            ..
        } = deps;
        Self {
            peer,
            files,
            payloads,
            events,
            active: None,
            slots: VecDeque::new(),
            receives: JoinSet::new(),
            connects: JoinSet::new(),
            connect_aborts: HashMap::new(),
            sends: JoinSet::new(),
            send_cancels: HashMap::new(),
            next_id: 1,
            max_queued_receives,
            #[cfg(test)]
            connects_completed,
        }
    }

    pub(crate) fn has_active_tasks(&self) -> bool {
        !self.receives.is_empty() || !self.connects.is_empty() || !self.sends.is_empty()
    }

    /// Cancel-safe wait for the next background transfer task completion.
    pub(crate) async fn next_completion(&mut self) -> TransferCompletion {
        let receives_open = !self.receives.is_empty();
        let connects_open = !self.connects.is_empty();
        let sends_open = !self.sends.is_empty();
        tokio::select! {
            joined = self.receives.join_next(), if receives_open => {
                TransferCompletion::Receive(joined)
            }
            joined = self.connects.join_next(), if connects_open => {
                TransferCompletion::Connect(joined.map(Box::new))
            }
            joined = self.sends.join_next(), if sends_open => {
                TransferCompletion::Send(joined)
            }
        }
    }

    pub(crate) async fn handle_completion(&mut self, completion: TransferCompletion) {
        match completion {
            TransferCompletion::Receive(joined) => self.receive_finished(joined),
            TransferCompletion::Connect(joined) => {
                self.connect_finished(joined.map(|b| *b)).await;
            }
            TransferCompletion::Send(joined) => self.send_finished(joined),
        }
    }

    pub(crate) async fn enqueue_all(&mut self, transfers: Vec<Transfer>) {
        for transfer in transfers {
            self.enqueue(transfer).await;
        }
    }

    async fn enqueue(&mut self, transfer: Transfer) {
        if self.slots.len() >= self.max_queued_receives {
            tracing::warn!(
                device_id = %self.peer.device_id,
                max = self.max_queued_receives,
                "receive queue full"
            );
            emit(
                &self.events,
                &self.peer.device_id,
                PluginEvent::ShareFailed {
                    transfer_id: 0,
                    reason: format!("receive queue full (max {})", self.max_queued_receives),
                },
            )
            .await;
            return;
        }

        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let Transfer::ReceiveFile {
            filename,
            size,
            offer,
        } = transfer;
        let intent = Transfer::ReceiveFile {
            filename,
            size,
            offer,
        };
        match offer {
            Some(offer) => {
                self.slots.push_back(Slot::Connecting { id, intent });
                let peer = self.peer.clone();
                let payloads = Arc::clone(&self.payloads);
                let abort = self.connects.spawn(async move {
                    let result = payloads.connect(peer, offer).await;
                    (id, result)
                });
                self.connect_aborts.insert(id, abort);
            }
            None => self.slots.push_back(Slot::Queued { id, intent }),
        }
    }

    /// Start the front slot when no receive is active.
    pub(crate) fn start_front(&mut self) {
        if self.active.is_some() {
            return;
        }
        let Some(front) = self.slots.front() else {
            return;
        };
        if matches!(front, Slot::Connecting { .. }) {
            return;
        }
        let Some(slot) = self.slots.pop_front() else {
            return;
        };
        match slot {
            Slot::Queued { id, intent } => self.spawn_receive(id, intent, None),
            Slot::Ready {
                id,
                intent,
                pending,
            } => self.spawn_receive(id, intent, Some(*pending)),
            Slot::Connecting { .. } => {}
        }
    }

    fn spawn_receive(&mut self, id: u64, intent: Transfer, pending: Option<PendingPayload>) {
        let (cancel_tx, cancel_rx) = oneshot::channel();
        self.active = Some(ActiveReceive {
            id,
            cancel: Some(cancel_tx),
        });
        let env = TransferTaskEnv {
            files: Arc::clone(&self.files),
            payloads: Arc::clone(&self.payloads),
            events: self.events.clone(),
        };
        let device_id = self.peer.device_id.clone();
        self.receives.spawn(async move {
            receive_transfer(id, intent, pending, env, device_id, cancel_rx).await;
        });
    }

    fn receive_finished(&mut self, joined: Option<Result<(), JoinError>>) {
        if let Some(Err(error)) = joined {
            if !error.is_cancelled() {
                tracing::warn!(
                    device_id = %self.peer.device_id,
                    %error,
                    "receive task ended abnormally"
                );
            }
        }
        self.active = None;
    }

    async fn connect_finished(&mut self, joined: Option<ConnectJoin>) {
        let Some(Ok((id, result))) = joined else {
            return;
        };
        self.connect_aborts.remove(&id);
        let Some(index) = self.slots.iter().position(|slot| slot.id() == id) else {
            return;
        };
        match result {
            Ok(pending) => {
                if let Some(Slot::Connecting { id, intent }) = self.slots.remove(index) {
                    self.slots.insert(
                        index,
                        Slot::Ready {
                            id,
                            intent,
                            pending: Box::new(pending),
                        },
                    );
                    #[cfg(test)]
                    self.connects_completed.fetch_add(1, Ordering::SeqCst);
                }
            }
            Err(error) => {
                let _ = self.slots.remove(index);
                emit(
                    &self.events,
                    &self.peer.device_id,
                    PluginEvent::ShareFailed {
                        transfer_id: id,
                        reason: error.to_string(),
                    },
                )
                .await;
            }
        }
    }

    /// Spawn one outbound share. The reply resolves when the transfer ends.
    pub(crate) fn share_file(
        &mut self,
        path: PathBuf,
        link: &LinkHandle,
        reply: oneshot::Sender<Result<TransferOutcome, TransferError>>,
    ) {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let (cancel_tx, cancel_rx) = oneshot::channel();
        self.send_cancels.insert(id, cancel_tx);

        let env = TransferTaskEnv {
            files: Arc::clone(&self.files),
            payloads: Arc::clone(&self.payloads),
            events: self.events.clone(),
        };
        let peer = self.peer.clone();
        let link = LinkHandle::clone(link);
        self.sends.spawn(async move {
            let result = outbound_share(id, env, peer, path, link, cancel_rx).await;
            if reply.send(result).is_err() {
                tracing::debug!("outbound share reply dropped");
            }
            id
        });
    }

    fn send_finished(&mut self, joined: Option<Result<u64, JoinError>>) {
        match joined {
            Some(Ok(id)) => {
                self.send_cancels.remove(&id);
            }
            Some(Err(error)) if !error.is_cancelled() => {
                tracing::warn!(
                    device_id = %self.peer.device_id,
                    %error,
                    "share task ended abnormally"
                );
            }
            Some(Err(_)) | None => {}
        }
    }

    /// Cancel an active or queued inbound or outbound transfer by ID.
    pub(crate) async fn cancel_transfer(&mut self, transfer_id: u64) -> bool {
        if let Some(active) = self.active.as_mut() {
            if active.id == transfer_id {
                if let Some(cancel_tx) = active.cancel.take() {
                    let _ = cancel_tx.send(());
                    return true;
                }
                return false;
            }
        }
        if let Some(index) = self.slots.iter().position(|slot| slot.id() == transfer_id) {
            let _ = self.slots.remove(index);
            if let Some(abort) = self.connect_aborts.remove(&transfer_id) {
                abort.abort();
            }
            emit(
                &self.events,
                &self.peer.device_id,
                PluginEvent::ShareFailed {
                    transfer_id,
                    reason: "cancelled by user".to_string(),
                },
            )
            .await;
            emit_transfer_finished(&self.events, &self.peer.device_id, transfer_id);
            return true;
        }
        if let Some(cancel_tx) = self.send_cancels.remove(&transfer_id) {
            let _ = cancel_tx.send(());
            return true;
        }
        false
    }

    /// Stop every transfer, close held sockets and remove temp files.
    pub(crate) async fn shutdown(mut self, reason: &str) {
        tracing::debug!(
            device_id = %self.peer.device_id,
            %reason,
            "stopping the transfer runner"
        );
        self.receives.abort_all();
        while self.receives.join_next().await.is_some() {}
        self.connects.abort_all();
        while self.connects.join_next().await.is_some() {}
        self.sends.abort_all();
        while self.sends.join_next().await.is_some() {}
        self.connect_aborts.clear();
        self.send_cancels.clear();
        self.slots.clear();
        self.active = None;
    }
}

fn emit_transfer_started(
    events: &mpsc::Sender<DaemonEvent>,
    device_id: &DeviceId,
    transfer_id: u64,
    filename: Option<String>,
    direction: &'static str,
    total: Option<u64>,
) {
    let message = DaemonEvent::TransferStarted {
        device_id: device_id.clone(),
        transfer_id,
        filename,
        direction,
        total,
    };
    if events.try_send(message).is_err() {
        tracing::debug!(%device_id, transfer_id, "dropping transfer metadata event for a full queue");
    }
}

fn emit_transfer_finished(
    events: &mpsc::Sender<DaemonEvent>,
    device_id: &DeviceId,
    transfer_id: u64,
) {
    let message = DaemonEvent::TransferFinished {
        device_id: device_id.clone(),
        transfer_id,
    };
    if events.try_send(message).is_err() {
        tracing::debug!(%device_id, transfer_id, "dropping transfer finished event for a full queue");
    }
}

struct TransferTaskEnv {
    files: Arc<dyn Files>,
    payloads: Arc<PayloadService>,
    events: mpsc::Sender<DaemonEvent>,
}

/// Run one outbound share to completion and return its outcome.
async fn outbound_share(
    id: u64,
    env: TransferTaskEnv,
    peer: PayloadPeer,
    path: PathBuf,
    link: LinkHandle,
    mut cancel_rx: oneshot::Receiver<()>,
) -> Result<TransferOutcome, TransferError> {
    let TransferTaskEnv {
        files,
        payloads,
        events,
    } = env;
    let outgoing = files.open_outgoing(&path).await?;
    let OutgoingFile {
        filename,
        size,
        created_ms,
        modified_ms,
        reader,
    } = outgoing;
    let display_name = filename.clone();
    let file = ShareFile {
        filename: Some(filename),
        size: PayloadSize::Known(size),
        created_ms,
        modified_ms,
        open: false,
        batch: None,
    };
    tracing::debug!(device_id = %peer.device_id, size, "outbound share starting");

    if size == 0 {
        let packet = file_request(&file, None)?;
        link.send(packet).await?;
        return Ok(TransferOutcome {
            bytes: 0,
            extra_bytes: 0,
        });
    }

    let prepared = payloads
        .prepare_send(
            peer.clone(),
            PayloadSource {
                size: Some(size),
                reader: Box::new(reader),
            },
        )
        .await?;
    let packet = file_request(&file, Some(prepared.port()))?;
    if let Err(error) = link.send(packet).await {
        // Dropping the prepared send closes the listener and releases the
        // active permit, so a failed packet send leaves no port open.
        drop(prepared);
        return Err(TransferError::Net(error));
    }

    emit_transfer_started(
        &events,
        &peer.device_id,
        id,
        Some(display_name),
        "outbound",
        Some(size),
    );
    let (progress_tx, mut progress_rx) = mpsc::channel(PROGRESS_QUEUE);
    let send = prepared.start(Some(progress_tx));
    tokio::pin!(send);
    let mut last_emit = Instant::now();
    let mut last_bytes = 0u64;
    let mut progress_open = true;
    let mut cancel_open = true;
    let outcome = loop {
        tokio::select! {
            biased;
            res = &mut cancel_rx, if cancel_open => match res {
                Ok(()) => {
                    emit_transfer_finished(&events, &peer.device_id, id);
                    return Err(TransferError::Cancelled);
                }
                Err(_) => cancel_open = false,
            },
            result = &mut send => break result,
            update = progress_rx.recv(), if progress_open => match update {
                Some(bytes) => {
                    if last_emit.elapsed() >= PROGRESS_INTERVAL
                        || bytes.saturating_sub(last_bytes) >= PROGRESS_BYTES
                    {
                        emit_progress(
                            &events,
                            &peer.device_id,
                            PluginEvent::ShareProgress {
                                transfer_id: id,
                                bytes,
                                total: Some(size),
                            },
                        );
                        last_emit = Instant::now();
                        last_bytes = bytes;
                    }
                }
                None => progress_open = false,
            },
        }
    };
    emit_transfer_finished(&events, &peer.device_id, id);
    let outcome = outcome?;
    tracing::debug!(
        device_id = %peer.device_id,
        bytes = outcome.bytes,
        "outbound share finished"
    );
    Ok(outcome)
}

async fn receive_transfer(
    id: u64,
    intent: Transfer,
    pending: Option<PendingPayload>,
    env: TransferTaskEnv,
    device_id: DeviceId,
    mut cancel_rx: oneshot::Receiver<()>,
) {
    let TransferTaskEnv {
        files,
        payloads,
        events,
    } = env;
    let Transfer::ReceiveFile {
        filename,
        size,
        offer,
    } = intent;
    let display_name = filename.clone();
    let declared = match size {
        PayloadSize::Known(bytes) => Some(bytes),
        PayloadSize::Unknown => None,
    };
    let mut incoming = match files
        .open_incoming(IncomingRequest {
            filename,
            size: declared,
            open: false,
        })
        .await
    {
        Ok(incoming) => incoming,
        Err(error) => {
            emit(
                &events,
                &device_id,
                PluginEvent::ShareFailed {
                    transfer_id: id,
                    reason: error.to_string(),
                },
            )
            .await;
            return;
        }
    };

    let Some(pending) = pending else {
        match incoming.commit().await {
            Ok(path) => {
                emit(
                    &events,
                    &device_id,
                    PluginEvent::ShareCompleted {
                        transfer_id: id,
                        path,
                        bytes: 0,
                    },
                )
                .await;
            }
            Err(error) => {
                emit(
                    &events,
                    &device_id,
                    PluginEvent::ShareFailed {
                        transfer_id: id,
                        reason: error.to_string(),
                    },
                )
                .await;
            }
        }
        return;
    };

    let total = offer.and_then(|offer| match offer.size {
        PayloadSize::Known(bytes) => Some(bytes),
        PayloadSize::Unknown => None,
    });
    emit_transfer_started(&events, &device_id, id, display_name, "inbound", total);

    let (progress_tx, mut progress_rx) = mpsc::channel(PROGRESS_QUEUE);
    let mut last_bytes = 0u64;
    let mut cancelled_by_user = false;
    let result = {
        let writer = incoming.writer();
        let receive = payloads.receive_pending(pending, writer, Some(progress_tx));
        tokio::pin!(receive);
        let mut last_emit = Instant::now();
        let mut progress_open = true;
        let mut cancel_open = true;
        loop {
            tokio::select! {
                biased;
                res = &mut cancel_rx, if cancel_open => match res {
                    Ok(()) => {
                        cancelled_by_user = true;
                        break None;
                    }
                    Err(_) => cancel_open = false,
                },
                result = &mut receive => break Some(result),
                update = progress_rx.recv(), if progress_open => match update {
                    Some(bytes) => {
                        if last_emit.elapsed() >= PROGRESS_INTERVAL
                            || bytes.saturating_sub(last_bytes) >= PROGRESS_BYTES
                        {
                            emit_progress(
                                &events,
                                &device_id,
                                PluginEvent::ShareProgress {
                                    transfer_id: id,
                                    bytes,
                                    total,
                                },
                            );
                            last_emit = Instant::now();
                            last_bytes = bytes;
                        }
                    }
                    None => progress_open = false,
                },
            }
        }
    };

    if cancelled_by_user {
        incoming.abort().await;
        emit(
            &events,
            &device_id,
            PluginEvent::ShareFailed {
                transfer_id: id,
                reason: "cancelled by user".to_string(),
            },
        )
        .await;
        emit_transfer_finished(&events, &device_id, id);
        return;
    }

    let Some(result) = result else {
        incoming.abort().await;
        emit_transfer_finished(&events, &device_id, id);
        return;
    };

    // A transfer may finish before the select loop drains its progress queue.
    // Report its final byte count before completion, even for a fast transfer.
    // Progress is still best-effort when the daemon event queue is full.
    if let Ok(outcome) = &result {
        if outcome.bytes > last_bytes {
            emit_progress(
                &events,
                &device_id,
                PluginEvent::ShareProgress {
                    transfer_id: id,
                    bytes: outcome.bytes,
                    total,
                },
            );
        }
    }

    match result {
        Ok(outcome) => match incoming.commit().await {
            Ok(path) => {
                emit(
                    &events,
                    &device_id,
                    PluginEvent::ShareCompleted {
                        transfer_id: id,
                        path,
                        bytes: outcome.bytes,
                    },
                )
                .await;
            }
            Err(error) => {
                emit(
                    &events,
                    &device_id,
                    PluginEvent::ShareFailed {
                        transfer_id: id,
                        reason: error.to_string(),
                    },
                )
                .await;
            }
        },
        Err(error) => {
            incoming.abort().await;
            emit(
                &events,
                &device_id,
                PluginEvent::ShareFailed {
                    transfer_id: id,
                    reason: error.to_string(),
                },
            )
            .await;
        }
    }
    emit_transfer_finished(&events, &device_id, id);
}
