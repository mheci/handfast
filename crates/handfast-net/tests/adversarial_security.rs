//! Adversarial TLS certificate pinning, MITM spoofing rejection, unpair/re-pair
//! identity rotation, slowloris DoS resilience, and rapid reconnect stress tests.

use std::error::Error;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use handfast_net::{
    Fingerprint, LinkEvent, LinkLimits, LinkListener, LinkManager, LinkManagerHandle,
    LocalEndpoint, PairingAction, PairingSession, PairingState, ShareEvent, TlsIdentity,
    TrustTable, MAX_LINK_LINE, SHARE_EVENT_QUEUE,
};
use handfast_proto::{
    types, Capabilities, DeviceId, DeviceName, DeviceType, Identity, PairingRequest,
};
use handfast_testkit::peer::PeerConfig;
use handfast_testkit::tls_peer::{accept, dial, TlsPeerConfig, TlsVersion};
use handfast_testkit::WirePacket;
use serde_json::json;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

const LOCAL_ID: &str = "00112233445566778899aabbccddeeff";
const PEER_ID: &str = "fedcba9876543210fedcba9876543210";

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

fn device_id(value: &str) -> Result<DeviceId, Box<dyn Error + Send + Sync>> {
    Ok(DeviceId::new(value)?)
}

fn local_endpoint(id: &str) -> Result<Arc<LocalEndpoint>, Box<dyn Error + Send + Sync>> {
    let tls = Arc::new(TlsIdentity::generate(device_id(id)?)?);
    let identity = Identity::new(
        tls.device_id().clone(),
        DeviceName::new("Handfast adversarial security test"),
        DeviceType::Desktop,
        Capabilities::new([types::PING, types::PAIR], [types::PING])?,
        Some(1716),
    );
    Ok(Arc::new(LocalEndpoint::new(tls, identity)?))
}

fn fresh_peer_identity(id: &str) -> Result<TlsPeerConfig, Box<dyn Error + Send + Sync>> {
    let mut cfg = PeerConfig::client();
    cfg.device_id = id.to_string();
    Ok(TlsPeerConfig::ecdsa(cfg, TlsVersion::Tls13)?)
}

fn ping_wire(msg: &str) -> WirePacket {
    WirePacket {
        id: 1,
        ptype: types::PING.to_string(),
        body: json!({ "message": msg })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        payload_size: None,
        payload_transfer_info: None,
    }
}

struct Harness {
    handle: LinkManagerHandle,
    events: mpsc::Receiver<LinkEvent>,
    _share_events: mpsc::Receiver<ShareEvent>,
    task: JoinHandle<handfast_net::Result<()>>,
    address: SocketAddr,
}

async fn start_manager(
    trust: TrustTable,
    limits: LinkLimits,
) -> Result<Harness, Box<dyn Error + Send + Sync>> {
    let local = local_endpoint(LOCAL_ID)?;
    let listener = LinkListener::bind_in_range(1716, Arc::clone(local.tls())).await?;
    let address = SocketAddr::from(([127, 0, 0, 1], listener.local_addr()?.port()));
    let (events_tx, events_rx) = mpsc::channel(256);
    let (share_tx, share_rx) = mpsc::channel(SHARE_EVENT_QUEUE);
    let (handle, task) = LinkManager::start_with_tick(
        listener,
        local,
        trust,
        limits,
        events_tx,
        share_tx,
        Duration::from_millis(50),
    );
    Ok(Harness {
        handle,
        events: events_rx,
        _share_events: share_rx,
        task,
        address,
    })
}

async fn recv_event(
    events: &mut mpsc::Receiver<LinkEvent>,
) -> Result<LinkEvent, Box<dyn Error + Send + Sync>> {
    let maybe = tokio::time::timeout(Duration::from_secs(3), events.recv()).await?;
    maybe.ok_or_else(|| "manager event channel closed unexpectedly".into())
}

#[tokio::test]
async fn mitm_spoofed_certificate_for_paired_device_is_rejected_and_unpair_repair_rotates_cleanly(
) -> TestResult {
    let cert_a = Arc::new(fresh_peer_identity(PEER_ID)?);
    let cert_b_mitm = Arc::new(fresh_peer_identity(PEER_ID)?);
    let fp_a = Fingerprint::of_certificate(cert_a.cert_der());
    let fp_b = Fingerprint::of_certificate(cert_b_mitm.cert_der());
    assert_ne!(
        fp_a, fp_b,
        "distinct ECDSA keypairs must have distinct pins"
    );

    let peer_dev_id = device_id(PEER_ID)?;
    let mut trust = TrustTable::default();
    trust.set(peer_dev_id.clone(), fp_a);

    let limits = LinkLimits {
        per_ip_interval: Duration::ZERO,
        ..LinkLimits::default()
    };
    let mut harness = start_manager(trust, limits).await?;

    // 1. MITM inbound dial claiming paired PEER_ID with unpinned cert_b_mitm is rejected
    //    before any Connected or Packet event can reach the application.
    if let Ok(mut imposter) = dial(harness.address, LOCAL_ID, &cert_b_mitm).await {
        let _ = imposter.send(&ping_wire("mitm-inbound")).await;
        let closed = tokio::time::timeout(Duration::from_secs(2), imposter.recv()).await;
        assert!(matches!(closed, Ok(Ok(None)) | Ok(Err(_))));
    }
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        harness.events.try_recv().is_err(),
        "MITM inbound attempt must emit zero Connected or Packet events"
    );

    // 2. MITM outbound dial (`consider_peer`) presenting cert_b_mitm is also rejected.
    let mitm_listener = TcpListener::bind("127.0.0.1:0").await?;
    let mitm_addr = mitm_listener.local_addr()?;
    let mitm_cfg = Arc::clone(&cert_b_mitm);
    let mitm_server = tokio::spawn(async move { accept(&mitm_listener, &mitm_cfg).await });
    harness.handle.consider_peer(peer_dev_id.clone(), mitm_addr);
    let mitm_accept = tokio::time::timeout(Duration::from_secs(3), mitm_server).await??;
    if let Ok(mut conn) = mitm_accept {
        let _ = conn.send(&ping_wire("mitm-outbound")).await;
    }
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        harness.events.try_recv().is_err(),
        "MITM outbound attempt must emit zero Connected or Packet events"
    );

    // 3. Genuine pinned cert_a still connects as `paired == true` and dispatches packets.
    let mut genuine = dial(harness.address, LOCAL_ID, &cert_a).await?;
    let ev = recv_event(&mut harness.events).await?;
    assert!(matches!(ev, LinkEvent::Connected { paired: true, .. }));

    genuine.send(&ping_wire("genuine-a")).await?;
    let ev = recv_event(&mut harness.events).await?;
    assert!(
        matches!(ev, LinkEvent::Packet { ref packet, .. } if packet.body["message"] == json!("genuine-a"))
    );

    // 4. Unpair (`set_trust(None)`) closes cert_a's link and allows re-pairing cert_b_mitm.
    harness.handle.set_trust(peer_dev_id.clone(), None).await?;
    let ev = recv_event(&mut harness.events).await?;
    assert!(
        matches!(ev, LinkEvent::Disconnected { ref device_id, .. } if *device_id == peer_dev_id)
    );
    drop(genuine);

    // Connect with rotated cert_b_mitm: initially unpaired (`paired == false`), so
    // non-`kdeconnect.pair` packets are dropped at the unpaired gate!
    let mut rotated = dial(harness.address, LOCAL_ID, &cert_b_mitm).await?;
    let ev = recv_event(&mut harness.events).await?;
    assert!(matches!(ev, LinkEvent::Connected { paired: false, .. }));

    rotated
        .send(&ping_wire("must-be-dropped-while-unpaired"))
        .await?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        harness.events.try_recv().is_err(),
        "unpaired gate must drop non-pairing packets before pin is established"
    );

    // Pin rotated cert_b_mitm (`set_trust(Some(fp_b))`): gate opens immediately, and old cert_a is now rejected!
    harness
        .handle
        .set_trust(peer_dev_id.clone(), Some(fp_b))
        .await?;
    rotated.send(&ping_wire("rotated-b-accepted")).await?;
    let ev = recv_event(&mut harness.events).await?;
    assert!(
        matches!(ev, LinkEvent::Packet { ref packet, .. } if packet.body["message"] == json!("rotated-b-accepted"))
    );

    // Old cert_a can no longer authenticate as PEER_ID.
    if let Ok(mut old_imposter) = dial(harness.address, LOCAL_ID, &cert_a).await {
        let _ = old_imposter.send(&ping_wire("stale-cert-a")).await;
        let closed = tokio::time::timeout(Duration::from_secs(2), old_imposter.recv()).await;
        assert!(matches!(closed, Ok(Ok(None)) | Ok(Err(_))));
    }

    drop(rotated);
    harness.handle.shutdown();
    let _ = harness.task.await;
    Ok(())
}

#[tokio::test]
async fn slowloris_stalls_oversized_lines_and_rapid_session_replacement_do_not_starve_valid_peer(
) -> TestResult {
    let pinned_cfg = fresh_peer_identity(PEER_ID)?;
    let peer_dev_id = device_id(PEER_ID)?;
    let mut trust = TrustTable::default();
    trust.set(
        peer_dev_id.clone(),
        Fingerprint::of_certificate(pinned_cfg.cert_der()),
    );

    let limits = LinkLimits {
        per_ip_interval: Duration::ZERO,
        handshake_timeout: Duration::from_millis(250),
        ..LinkLimits::default()
    };
    let mut harness = start_manager(trust, limits).await?;

    // Spawn 4 concurrent slowloris raw TCP clients dripping partial bytes without newline.
    let mut slow_clients = Vec::new();
    for _ in 0..4 {
        let addr = harness.address;
        slow_clients.push(tokio::spawn(async move {
            if let Ok(mut tcp) = TcpStream::connect(addr).await {
                let _ = tcp.write_all(b"{\"id\":1,\"type\":").await;
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
        }));
    }

    // Spawn an unpaired peer sending an oversized post-TLS line (> MAX_LINK_LINE).
    let oversized_id = "11112222333344445555666677778888";
    let oversized_cfg = fresh_peer_identity(oversized_id)?;
    let addr = harness.address;
    let oversized_task = tokio::spawn(async move {
        if let Ok(mut rogue) = dial(addr, LOCAL_ID, &oversized_cfg).await {
            let _ = rogue.send_oversized_line(MAX_LINK_LINE + 64).await;
        }
    });

    // Rapidly connect and replace the pinned peer 6 times back-to-back while slowloris & oversized attacks run.
    let mut final_peer = None;
    for round in 0..6 {
        let mut conn = dial(harness.address, LOCAL_ID, &pinned_cfg).await?;
        if round == 5 {
            conn.send(&ping_wire("surviving-session")).await?;
            final_peer = Some(conn);
        } else {
            drop(conn);
        }
    }

    // Drain manager events until the surviving session's `"surviving-session"` packet arrives.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut saw_surviving_packet = false;
    while tokio::time::Instant::now() < deadline {
        let Ok(Some(ev)) =
            tokio::time::timeout(Duration::from_millis(500), harness.events.recv()).await
        else {
            break;
        };
        if let LinkEvent::Packet { device_id, packet } = ev {
            if device_id == peer_dev_id && packet.body["message"] == json!("surviving-session") {
                saw_surviving_packet = true;
                break;
            }
        }
    }
    assert!(
        saw_surviving_packet,
        "valid pinned session must deliver packets despite concurrent slowloris + oversized attacks and rapid replacement"
    );

    let _ = oversized_task.await;
    for t in slow_clients {
        let _ = t.await;
    }
    drop(final_peer);
    harness.handle.shutdown();
    let _ = harness.task.await;
    Ok(())
}

#[test]
fn pairing_session_rejects_negative_timestamps_extreme_skew_and_self_accept_attacks() -> TestResult
{
    let mut s = PairingSession::new();
    assert!(s.request(-1).is_err());
    assert!(s.request(i64::MIN).is_err());
    assert_eq!(s.state(), PairingState::Unpaired);

    assert!(s.handle_at(&PairingRequest::request(-500), 500).is_err());
    assert!(s
        .handle_at(&PairingRequest::request(i64::MIN), 1_700_000_000)
        .is_err());
    assert!(s
        .handle_at(&PairingRequest::request(i64::MAX), 1_700_000_000)
        .is_err());
    assert!(s
        .handle_at_for_version(&PairingRequest::accept(), 7, -1)
        .is_err());
    assert_eq!(s.state(), PairingState::Unpaired);

    // Inbound peer request followed by peer's own v8 accept attempt must fail and stay Requested.
    let action = s.handle_at(&PairingRequest::request(1_700_000_000), 1_700_000_000)?;
    assert_eq!(action, Some(PairingAction::RequestReceived));
    assert!(s
        .handle_at(&PairingRequest::accept(), 1_700_000_005)
        .is_err());
    assert_eq!(
        s.state(),
        PairingState::Requested {
            timestamp: 1_700_000_000
        }
    );
    Ok(())
}
