//! The terminal pairing prompt and the only writer of peer trust.
//!
//! The prompt window is the protocol's 30-second request window. The manager's
//! 60-second unpaired idle timeout starts from the last inbound packet, and the
//! pairing request itself resets it, so a decision always lands before the link
//! can be closed for idleness.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use handfast_net::{
    Fingerprint, LinkHandle, LinkManagerHandle, PeerCertificate, PAIRING_TIMEOUT_SECS,
};
use handfast_proto::{DeviceId, Identity, PairingRequest};
use handfast_store::Store;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};

use crate::session::DaemonEvent;

/// How long the terminal prompt waits for an answer.
pub const PROMPT_TIMEOUT: Duration = Duration::from_secs(PAIRING_TIMEOUT_SECS as u64);

/// Pending prompts. Prompts are serialized so one stdin reader serves them all.
const PROMPT_QUEUE: usize = 8;

/// Lines read while no prompt is open are tagged and queued.
const ANSWER_QUEUE: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingDecision {
    /// Write the pin and send the acceptance.
    Accept,
    /// Send the rejection and write no pin.
    Reject,
    /// The link closed or was unpaired before anyone answered.
    Cancelled,
}

/// One queued prompt. The daemon cancels it when the link closes.
pub struct PromptRequest {
    /// Authenticated peer.
    pub peer: Identity,
    /// Peer certificate shown in the prompt.
    pub certificate: PeerCertificate,
    /// 8-character uppercase hex SAS verification key matching KDE Connect.
    pub verification_key: Option<String>,
    /// Link the answer applies to.
    pub link: LinkHandle,
    /// Prompt generation, so a stale outcome cannot clear a newer prompt.
    pub token: u64,
    /// The daemon signals this when the link closes or is unpaired.
    pub cancel: oneshot::Receiver<()>,
    /// The daemon answers here when the control channel or the window decides.
    pub decision: oneshot::Receiver<PairingDecision>,
}

/// Start the single prompt worker.
///
/// The stdin reader is only started lazily when the first pairing prompt opens
/// (and aborted when the worker stops), so a daemon that never prompts —
/// including automated tests and background services — never pins a blocking
/// stdin thread on Windows.
pub fn spawn(
    store: Arc<Store>,
    links: LinkManagerHandle,
    events: mpsc::Sender<DaemonEvent>,
) -> (mpsc::Sender<PromptRequest>, tokio::task::JoinHandle<()>) {
    let generation = Arc::new(AtomicU64::new(0));
    let (tx, rx) = mpsc::channel(PROMPT_QUEUE);
    let task = tokio::spawn(run(store, links, events, generation, rx));
    (tx, task)
}

async fn read_answers<R>(
    mut reader: R,
    generation: Arc<AtomicU64>,
    answers: mpsc::Sender<(u64, String)>,
) where
    R: AsyncBufRead + Unpin,
{
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line).await {
            Ok(0) | Err(_) => {
                // A daemon started by the logon task or a window has no
                // terminal. Keep the sender alive so a prompt still waits for
                // a control or GUI decision.
                std::future::pending::<()>().await;
            }
            Ok(_) => {
                // Tag the line with the prompt window that was open when it
                // arrived, so a later prompt cannot consume a stale answer.
                let generation = generation.load(Ordering::SeqCst);
                if answers.send((generation, line)).await.is_err() {
                    break;
                }
            }
        }
    }
}

async fn run(
    store: Arc<Store>,
    links: LinkManagerHandle,
    events: mpsc::Sender<DaemonEvent>,
    generation: Arc<AtomicU64>,
    mut requests: mpsc::Receiver<PromptRequest>,
) {
    let mut writer = tokio::io::stdout();
    let (answers_tx, mut answers) = mpsc::channel(ANSWER_QUEUE);
    let mut reader_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut answers_tx = Some(answers_tx);

    while let Some(mut request) = requests.recv().await {
        let current = generation.fetch_add(1, Ordering::SeqCst) + 1;
        if reader_task.is_none() {
            if let Some(tx) = answers_tx.take() {
                reader_task = Some(tokio::spawn(read_answers(
                    tokio::io::BufReader::new(tokio::io::stdin()),
                    Arc::clone(&generation),
                    tx,
                )));
            }
        }
        let decision = prompt(
            &mut writer,
            &mut answers,
            current,
            &mut request,
            PROMPT_TIMEOUT,
        )
        .await;

        match decision {
            PairingDecision::Accept => {
                accept(
                    Arc::clone(&store),
                    links.clone(),
                    request.peer,
                    request.certificate,
                    request.link,
                    request.token,
                    events.clone(),
                )
                .await;
            }
            PairingDecision::Reject => {
                reject(
                    request.link,
                    request.peer.device_id,
                    request.token,
                    events.clone(),
                )
                .await;
            }
            PairingDecision::Cancelled => {}
        }
    }

    if let Some(task) = reader_task {
        task.abort();
    }
}

async fn prompt<W>(
    writer: &mut W,
    answers: &mut mpsc::Receiver<(u64, String)>,
    generation: u64,
    request: &mut PromptRequest,
    timeout: Duration,
) -> PairingDecision
where
    W: AsyncWrite + Unpin,
{
    let cancel = &mut request.cancel;
    if matches!(
        cancel.try_recv(),
        Ok(()) | Err(oneshot::error::TryRecvError::Closed)
    ) {
        request.decision.close();
        return PairingDecision::Cancelled;
    }

    let name = request.peer.device_name.as_str();
    let id = request.peer.device_id.as_str();
    let fingerprint = request.certificate.fingerprint().to_hex();
    let key_line = match request.verification_key.as_deref() {
        Some(key) => format!("Verification key: {key}\n"),
        None => String::new(),
    };
    let text = format!(
        "\nPairing request from {name} ({id})\n{key_line}Certificate fingerprint: {fingerprint}\nAccept? [y/N] "
    );
    // A failed write must not reject: a daemon with no terminal still waits
    // for a control or GUI decision.
    let _ = writer.write_all(text.as_bytes()).await;
    let _ = writer.flush().await;

    let decision = tokio::select! {
        biased;
        _ = &mut *cancel => PairingDecision::Cancelled,
        // A dropped sender means the daemon withdrew the prompt.
        decision = &mut request.decision => decision.unwrap_or(PairingDecision::Cancelled),
        answer = read_answer(answers, generation, timeout) => answer,
    };
    // The answer is final. A decision that arrives during accept or reject must
    // fail instead of reporting a success that nothing will act on.
    request.decision.close();
    decision
}

/// Read lines until one belongs to this prompt window. Lines read for an
/// earlier window, including a timed-out one, are discarded without resetting
/// the deadline. Line generation 0 is input that arrived before the first
/// prompt; the first prompt accepts it so piped stdin still works.
async fn read_answer(
    answers: &mut mpsc::Receiver<(u64, String)>,
    generation: u64,
    timeout: Duration,
) -> PairingDecision {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(remaining, answers.recv()).await {
            Ok(Some((line_generation, line)))
                if line_generation == generation || (generation == 1 && line_generation == 0) =>
            {
                return if line.trim().eq_ignore_ascii_case("y") {
                    PairingDecision::Accept
                } else {
                    PairingDecision::Reject
                };
            }
            Ok(Some(_)) => continue,
            Ok(None) | Err(_) => return PairingDecision::Reject,
        }
    }
}

/// Commit a peer's [`Fingerprint`] across both the durable [`Store`] and the
/// live [`LinkManagerHandle`], rolling back the durable write if the manager
/// rejects the pin.
pub async fn pin_peer(
    store: &Arc<Store>,
    links: &LinkManagerHandle,
    device_id: &DeviceId,
    pin: Fingerprint,
) -> Result<(), String> {
    let id = device_id.as_str().to_string();
    let stored = Arc::clone(store)
        .run_blocking(move |store| store.set_trusted(&id, Some(*pin.as_bytes())))
        .await;
    match stored {
        Ok(true) => {}
        Ok(false) => {
            tracing::warn!(%device_id, "cannot pin an unknown device");
            return Err(format!("cannot pin unknown device {device_id}"));
        }
        Err(error) => {
            tracing::warn!(%error, %device_id, "failed to persist the peer pin");
            return Err(format!("failed to persist peer pin: {error}"));
        }
    }

    if let Err(error) = links.set_trust(device_id.clone(), Some(pin)).await {
        tracing::warn!(%error, %device_id, "the manager rejected the pin; rolling back");
        let id = device_id.as_str().to_string();
        if let Err(rollback_error) = Arc::clone(store)
            .run_blocking(move |store| store.set_trusted(&id, None))
            .await
        {
            tracing::warn!(%rollback_error, %device_id, "failed to roll back the stored pin");
        }
        return Err(format!("link manager rejected peer pin: {error}"));
    }

    tracing::info!(
        %device_id,
        fingerprint = %pin.to_hex(),
        "pairing pin written"
    );
    Ok(())
}

/// Clear a peer's [`Fingerprint`] once in the durable [`Store`] and then in
/// the live [`LinkManagerHandle`].
pub async fn unpin_peer(store: &Arc<Store>, links: &LinkManagerHandle, device_id: &DeviceId) {
    let id = device_id.as_str().to_string();
    if let Err(error) = Arc::clone(store)
        .run_blocking(move |store| store.set_trusted(&id, None))
        .await
    {
        tracing::warn!(%error, %device_id, "failed to clear the stored pin");
    }
    if let Err(error) = links.set_trust(device_id.clone(), None).await {
        tracing::warn!(%error, %device_id, "failed to clear the manager pin");
    }
}

async fn accept(
    store: Arc<Store>,
    links: LinkManagerHandle,
    peer: Identity,
    certificate: PeerCertificate,
    link: LinkHandle,
    token: u64,
    events: mpsc::Sender<DaemonEvent>,
) {
    let device_id = peer.device_id.clone();
    let pin = certificate.fingerprint();

    if pin_peer(&store, &links, &device_id, pin).await.is_err() {
        reject(link, device_id, token, events).await;
        return;
    }

    let packet = match PairingRequest::accept().to_packet() {
        Ok(packet) => packet,
        Err(error) => {
            tracing::warn!(%error, %device_id, "failed to build the pairing acceptance");
            unpin_peer(&store, &links, &device_id).await;
            reject(link, device_id, token, events).await;
            return;
        }
    };
    if let Err(error) = link.send(packet).await {
        // The user accepted this certificate, so the pin stays. The session is
        // still created; the manager stops it if the link is already gone.
        tracing::warn!(%error, %device_id, "failed to send the pairing acceptance");
    }

    if events
        .send(DaemonEvent::PairingAccepted { device_id, token })
        .await
        .is_err()
    {
        tracing::warn!("daemon stopped before the session was created");
    }
}

async fn reject(
    link: LinkHandle,
    device_id: DeviceId,
    token: u64,
    events: mpsc::Sender<DaemonEvent>,
) {
    if let Ok(packet) = PairingRequest::reject().to_packet() {
        if let Err(error) = link.send(packet).await {
            tracing::debug!(%error, %device_id, "failed to send the pairing rejection");
        }
    }
    let _ = events
        .send(DaemonEvent::PairingRejected { device_id, token })
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use handfast_net::{LinkLimits, TlsIdentity};
    use handfast_proto::{Capabilities, DeviceName, DeviceType};

    fn peer() -> (Identity, PeerCertificate) {
        let device_id = DeviceId::new("00112233445566778899aabbccddeeff").expect("valid test ID");
        let tls = TlsIdentity::generate(device_id.clone()).expect("generate the test certificate");
        let certificate =
            PeerCertificate::parse(tls.cert_der()).expect("parse the test certificate");
        let identity = Identity::new(
            device_id,
            DeviceName::new("Test peer"),
            DeviceType::Phone,
            Capabilities::default(),
            Some(1716),
        );
        (identity, certificate)
    }

    /// One prompt request with its senders held open for the call.
    fn prompt_request() -> (
        PromptRequest,
        oneshot::Sender<()>,
        oneshot::Sender<PairingDecision>,
    ) {
        let (identity, certificate) = peer();
        let (cancel, cancel_rx) = oneshot::channel();
        let (decision, decision_rx) = oneshot::channel();
        let (link, _outbound) = mpsc::channel(1);
        let device_id = identity.device_id.clone();
        let request = PromptRequest {
            peer: identity,
            certificate,
            verification_key: Some("1A2B3C4D".to_string()),
            link: LinkHandle::from_channel(device_id, link),
            token: 1,
            cancel: cancel_rx,
            decision: decision_rx,
        };
        (request, cancel, decision)
    }

    async fn run_prompt(
        answers: &mut mpsc::Receiver<(u64, String)>,
        request: &mut PromptRequest,
        generation: u64,
        timeout: Duration,
    ) -> PairingDecision {
        prompt(
            &mut tokio::io::sink(),
            answers,
            generation,
            request,
            timeout,
        )
        .await
    }

    async fn answer(input: &str) -> PairingDecision {
        let (lines, mut answers) = mpsc::channel(ANSWER_QUEUE);
        lines
            .send((1, input.to_string()))
            .await
            .expect("the answer channel is open");
        let (mut request, _cancel, _decision) = prompt_request();
        run_prompt(&mut answers, &mut request, 1, PROMPT_TIMEOUT).await
    }

    #[tokio::test]
    async fn y_accepts() {
        assert_eq!(answer("y\n").await, PairingDecision::Accept);
    }

    #[tokio::test]
    async fn n_and_empty_input_reject() {
        assert_eq!(answer("n\n").await, PairingDecision::Reject);
        assert_eq!(answer("\n").await, PairingDecision::Reject);
    }

    #[tokio::test(start_paused = true)]
    async fn silence_times_out_and_rejects() {
        let (_lines, mut answers) = mpsc::channel(ANSWER_QUEUE);
        let (mut request, _cancel, _decision) = prompt_request();
        let decision = run_prompt(&mut answers, &mut request, 1, Duration::from_millis(10)).await;
        assert_eq!(decision, PairingDecision::Reject);
    }

    #[tokio::test(start_paused = true)]
    async fn a_timed_out_prompt_does_not_consume_a_later_answer() {
        let (lines, mut answers) = mpsc::channel(ANSWER_QUEUE);

        let (mut request, _cancel, _decision) = prompt_request();
        let first_decision =
            run_prompt(&mut answers, &mut request, 1, Duration::from_millis(10)).await;
        assert_eq!(first_decision, PairingDecision::Reject);

        lines
            .send((1, "y\n".to_string()))
            .await
            .expect("the answer channel is open");
        let (mut request, _cancel, _decision) = prompt_request();
        let second_decision =
            run_prompt(&mut answers, &mut request, 2, Duration::from_millis(10)).await;
        assert_eq!(
            second_decision,
            PairingDecision::Reject,
            "the stale answer must not satisfy the next prompt"
        );
    }

    #[tokio::test]
    async fn early_input_answers_the_first_prompt() {
        let (lines, mut answers) = mpsc::channel(ANSWER_QUEUE);
        lines
            .send((0, "y\n".to_string()))
            .await
            .expect("the answer channel is open");
        let (mut request, _cancel, _decision) = prompt_request();
        let decision = run_prompt(&mut answers, &mut request, 1, PROMPT_TIMEOUT).await;
        assert_eq!(decision, PairingDecision::Accept);
    }

    #[tokio::test]
    async fn a_cancelled_prompt_does_not_wait_for_an_answer() {
        let (_lines, mut answers) = mpsc::channel(ANSWER_QUEUE);
        let (mut request, cancel, _decision) = prompt_request();
        cancel.send(()).expect("the cancel receiver is open");
        let decision = run_prompt(&mut answers, &mut request, 1, PROMPT_TIMEOUT).await;
        assert_eq!(decision, PairingDecision::Cancelled);
    }

    #[tokio::test]
    async fn an_external_accept_answers_the_prompt() {
        let (_lines, mut answers) = mpsc::channel(ANSWER_QUEUE);
        let (mut request, _cancel, decision) = prompt_request();
        decision
            .send(PairingDecision::Accept)
            .expect("the decision receiver is open");
        let result = run_prompt(&mut answers, &mut request, 1, PROMPT_TIMEOUT).await;
        assert_eq!(result, PairingDecision::Accept);
    }

    #[tokio::test]
    async fn an_external_reject_answers_the_prompt() {
        let (_lines, mut answers) = mpsc::channel(ANSWER_QUEUE);
        let (mut request, _cancel, decision) = prompt_request();
        decision
            .send(PairingDecision::Reject)
            .expect("the decision receiver is open");
        let result = run_prompt(&mut answers, &mut request, 1, PROMPT_TIMEOUT).await;
        assert_eq!(result, PairingDecision::Reject);
    }

    #[tokio::test]
    async fn cancel_wins_over_an_external_decision() {
        let (_lines, mut answers) = mpsc::channel(ANSWER_QUEUE);
        let (mut request, cancel, decision) = prompt_request();
        cancel.send(()).expect("the cancel receiver is open");
        decision
            .send(PairingDecision::Accept)
            .expect("the decision receiver is open");
        let result = run_prompt(&mut answers, &mut request, 1, PROMPT_TIMEOUT).await;
        assert_eq!(result, PairingDecision::Cancelled);
    }

    #[tokio::test]
    async fn a_decision_after_the_terminal_answer_is_refused() {
        let (lines, mut answers) = mpsc::channel(ANSWER_QUEUE);
        lines
            .send((1, "n\n".to_string()))
            .await
            .expect("the answer channel is open");
        let (mut request, _cancel, decision) = prompt_request();
        let result = run_prompt(&mut answers, &mut request, 1, PROMPT_TIMEOUT).await;
        assert_eq!(result, PairingDecision::Reject);
        assert!(
            decision.send(PairingDecision::Accept).is_err(),
            "the prompt is final once it returns"
        );
    }

    #[tokio::test]
    async fn stdin_eof_keeps_the_prompt_open_for_an_external_decision() {
        let (lines, mut answers) = mpsc::channel(ANSWER_QUEUE);
        let reader = tokio::spawn(read_answers(
            tokio::io::BufReader::new(tokio::io::empty()),
            Arc::new(AtomicU64::new(0)),
            lines,
        ));
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(
            !reader.is_finished(),
            "EOF must keep the answer sender alive, not close the channel"
        );

        let (mut request, _cancel, decision) = prompt_request();
        decision
            .send(PairingDecision::Accept)
            .expect("the decision receiver is open");
        let result = run_prompt(&mut answers, &mut request, 1, PROMPT_TIMEOUT).await;
        assert_eq!(
            result,
            PairingDecision::Accept,
            "a prompt on a service with no terminal still takes the external answer"
        );
    }

    #[tokio::test]
    async fn pin_peer_rolls_back_durable_trust_when_the_manager_rejects_the_pin() {
        use handfast_net::{LinkListener, LinkManager, LocalEndpoint, TrustTable};
        use handfast_store::DeviceRecord;
        use handfast_testkit::peer::PeerConfig;
        use handfast_testkit::tls_peer::{TlsPeerConfig, TlsVersion};

        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(directory.path().join("state.db")).unwrap());
        let device_id = DeviceId::new("00112233445566778899aabbccddeeff").unwrap();

        let mut peer_identity = PeerConfig::client();
        peer_identity.device_id = device_id.as_str().to_string();
        let peer_identity =
            TlsPeerConfig::ecdsa(peer_identity, TlsVersion::Both).expect("build the testkit peer");
        let pin = Fingerprint::of_certificate(peer_identity.cert_der());

        let local_id = DeviceId::new("ffeeddccbbaa99887766554433221100").unwrap();
        let tls = Arc::new(TlsIdentity::generate(local_id.clone()).unwrap());
        let local = Arc::new(
            LocalEndpoint::new(
                Arc::clone(&tls),
                Identity::new(
                    local_id,
                    DeviceName::new("Rollback host"),
                    DeviceType::Desktop,
                    Capabilities::default(),
                    Some(1716),
                ),
            )
            .unwrap(),
        );
        let listener = LinkListener::bind_in_range(1716, Arc::clone(&tls))
            .await
            .expect("bind a listener in the KDE Connect range");
        let (events, _events_rx) = mpsc::channel(8);
        let (share_events, _share_rx) = mpsc::channel(8);
        let (links, task) = LinkManager::start(
            listener,
            local,
            TrustTable::default(),
            LinkLimits {
                per_ip_interval: Duration::ZERO,
                ..LinkLimits::default()
            },
            events,
            share_events,
        );

        // Pinning an unknown device fails before touching the manager.
        assert!(pin_peer(&store, &links, &device_id, pin).await.is_err());
        assert!(store.trust_table().unwrap().is_empty());

        // Once recorded in the store, pinning without an active authenticated
        // link fails at `LinkManager::set_trust` and rolls back the durable pin.
        store
            .upsert_device(&DeviceRecord {
                id: device_id.as_str().to_string(),
                name: "Rollback peer".to_string(),
                device_type: "phone".to_string(),
                paired: false,
                last_seen: Some(1_700_000_000),
                certificate_fingerprint: None,
            })
            .unwrap();
        assert!(
            pin_peer(&store, &links, &device_id, pin).await.is_err(),
            "manager rejects pin when no active link matches"
        );
        assert!(
            store.trust_table().unwrap().is_empty(),
            "failed manager commit automatically rolls back the durable pin"
        );

        links.shutdown();
        let _ = task.await;
    }

    #[tokio::test]
    async fn pin_peer_commits_and_unpin_peer_clears_durable_and_live_trust() {
        use std::net::{Ipv4Addr, SocketAddr};

        use handfast_net::{LinkEvent, LinkListener, LinkManager, LocalEndpoint, TrustTable};
        use handfast_store::DeviceRecord;
        use handfast_testkit::peer::PeerConfig;
        use handfast_testkit::tls_peer::{dial, TlsPeerConfig, TlsVersion};

        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(directory.path().join("state.db")).unwrap());
        let device_id = DeviceId::new("00112233445566778899aabbccddeeff").unwrap();
        store
            .upsert_device(&DeviceRecord {
                id: device_id.as_str().to_string(),
                name: "Trusted peer".to_string(),
                device_type: "phone".to_string(),
                paired: false,
                last_seen: Some(1_700_000_000),
                certificate_fingerprint: None,
            })
            .unwrap();

        let mut peer_identity = PeerConfig::client();
        peer_identity.device_id = device_id.as_str().to_string();
        let peer_identity =
            TlsPeerConfig::ecdsa(peer_identity, TlsVersion::Both).expect("build the testkit peer");
        let pin = Fingerprint::of_certificate(peer_identity.cert_der());

        let local_id = DeviceId::new("ffeeddccbbaa99887766554433221100").unwrap();
        let tls = Arc::new(TlsIdentity::generate(local_id.clone()).unwrap());
        let local = Arc::new(
            LocalEndpoint::new(
                Arc::clone(&tls),
                Identity::new(
                    local_id.clone(),
                    DeviceName::new("Pin host"),
                    DeviceType::Desktop,
                    Capabilities::default(),
                    Some(1716),
                ),
            )
            .unwrap(),
        );
        let listener = LinkListener::bind_in_range(1716, Arc::clone(&tls))
            .await
            .expect("bind a listener in the KDE Connect range");
        let address =
            SocketAddr::from((Ipv4Addr::LOCALHOST, listener.local_addr().unwrap().port()));
        let (events, mut events_rx) = mpsc::channel(8);
        let (share_events, _share_rx) = mpsc::channel(8);
        let (links, task) = LinkManager::start(
            listener,
            local,
            TrustTable::default(),
            LinkLimits {
                per_ip_interval: Duration::ZERO,
                ..LinkLimits::default()
            },
            events,
            share_events,
        );

        let first_peer = dial(address, local_id.as_str(), &peer_identity)
            .await
            .expect("peer completes unpaired handshake");
        let initial_paired = match tokio::time::timeout(Duration::from_secs(5), events_rx.recv())
            .await
            .expect("Connected arrives")
            .expect("manager running")
        {
            LinkEvent::Connected { paired, .. } => paired,
            other => panic!("expected Connected, got {other:?}"),
        };
        assert!(!initial_paired);

        pin_peer(&store, &links, &device_id, pin)
            .await
            .expect("pin_peer commits across store and manager");
        assert_eq!(
            store.trust_table().unwrap(),
            vec![(device_id.as_str().to_string(), *pin.as_bytes())]
        );

        unpin_peer(&store, &links, &device_id).await;
        assert!(
            store.trust_table().unwrap().is_empty(),
            "unpin_peer clears durable trust"
        );
        let _ = first_peer.close().await;
        let disconnected = tokio::time::timeout(Duration::from_secs(5), events_rx.recv())
            .await
            .expect("Disconnected arrives")
            .expect("manager running");
        assert!(matches!(disconnected, LinkEvent::Disconnected { .. }));

        let second_peer = dial(address, local_id.as_str(), &peer_identity)
            .await
            .expect("peer reconnects");
        let reconnected_paired =
            match tokio::time::timeout(Duration::from_secs(5), events_rx.recv())
                .await
                .expect("Connected arrives")
                .expect("manager running")
            {
                LinkEvent::Connected { paired, .. } => paired,
                other => panic!("expected Connected, got {other:?}"),
            };
        assert!(
            !reconnected_paired,
            "unpin_peer clears the live manager trust table"
        );

        second_peer.close().await.expect("close link");
        links.shutdown();
        let _ = task.await;
    }

    #[test]
    fn prompt_window_fits_inside_the_unpaired_idle_timeout() {
        assert!(
            PROMPT_TIMEOUT < LinkLimits::default().unpaired_idle_timeout,
            "a prompt must finish before the manager can close an idle unpaired link"
        );
    }
}
