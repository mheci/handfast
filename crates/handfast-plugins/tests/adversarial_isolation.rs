//! Cross-plugin panic/fault isolation and deterministic PRNG fuzzing across all 31 plugins.

use std::error::Error;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use handfast_desktop::MockDesktop;
use handfast_plugins::share::{is_safe_share_url, sanitize_share_filename};
use handfast_proto::{frame, types, DeviceId, DeviceName, DeviceType, Packet};
use handfast_runtime::{
    DesktopRequirement, Device, DeviceHost, Plugin, PluginConfig, PluginContext, PluginError,
    PluginEvent, PluginFactory, PluginMeta, PluginOutput, PluginStatus, Registry,
};
use serde_json::json;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

static PANICKER_META: PluginMeta = PluginMeta {
    name: "adversarial_panicker",
    title: "Adversarial Panicking Plugin",
    status: PluginStatus::Implemented,
    incoming: &[types::PING, types::MOUSEPAD_REQUEST],
    outgoing: &[],
    desktop: DesktopRequirement::None,
};

struct PanickingPlugin {
    disconnect_runs: Arc<AtomicUsize>,
}

#[async_trait]
impl Plugin for PanickingPlugin {
    fn meta(&self) -> &'static PluginMeta {
        &PANICKER_META
    }

    fn has_tick_work(&self) -> bool {
        false
    }

    fn has_telemetry(&self) -> bool {
        false
    }

    async fn on_packet(
        &mut self,
        _ctx: &mut PluginContext<'_>,
        packet: &Packet,
    ) -> Result<PluginOutput, PluginError> {
        assert_eq!(
            packet.ptype, "",
            "simulated hostile packet-triggered plugin panic"
        );
        Ok(PluginOutput::new())
    }

    async fn on_disconnect(
        &mut self,
        _ctx: &mut PluginContext<'_>,
    ) -> Result<PluginOutput, PluginError> {
        self.disconnect_runs.fetch_add(1, Ordering::SeqCst);
        Ok(PluginOutput::new())
    }
}

struct PanickingFactory {
    disconnect_runs: Arc<AtomicUsize>,
}

impl PluginFactory for PanickingFactory {
    fn meta(&self) -> &'static PluginMeta {
        &PANICKER_META
    }

    fn create(&self) -> Box<dyn Plugin> {
        Box::new(PanickingPlugin {
            disconnect_runs: Arc::clone(&self.disconnect_runs),
        })
    }
}

#[tokio::test]
async fn panicking_plugin_is_isolated_without_starving_or_corrupting_31_production_siblings(
) -> TestResult {
    let disconnect_runs = Arc::new(AtomicUsize::new(0));
    let mut factories: Vec<Box<dyn PluginFactory>> = vec![Box::new(PanickingFactory {
        disconnect_runs: Arc::clone(&disconnect_runs),
    })];
    for prod in handfast_plugins::registry().into_factories() {
        factories.push(prod);
    }
    let registry = Registry::new(factories);

    let mock = MockDesktop::with_files()?;
    let desktop = mock.desktop();
    let device = Device::new(
        DeviceId::generate(),
        DeviceName::new("Stress Phone"),
        DeviceType::Phone,
    );
    let mut host =
        DeviceHost::with_config(device, &registry, desktop, Arc::new(PluginConfig::new()));
    let _ = host.on_connect().await;

    // First PING triggers panic in `adversarial_panicker` AND still reaches `ping` sibling in the same dispatch!
    let ping_pkt = Packet::from_body(types::PING, &json!({ "message": "broadcast-survives" }))?;
    let first = host.dispatch(&ping_pkt).await;
    assert_eq!(first.errors.len(), 1, "panic recorded once");
    assert!(
        first.events.iter().any(|ev| matches!(
            ev,
            PluginEvent::Ping {
                message: Some(msg)
            } if msg == "broadcast-survives"
        )),
        "healthy sibling plugin received the broadcast packet despite panicking peer"
    );
    assert!(!host.is_healthy("adversarial_panicker"));
    assert!(host.is_healthy("ping"));
    assert!(host.is_healthy("mousepad"));

    // Hammer 500 mixed high-frequency and unknown-future packets after the fault: zero errors, zero panics.
    let move_pkt = Packet::from_body(types::MOUSEPAD_REQUEST, &json!({ "dx": 3.0, "dy": -2.0 }))?;
    let future_pkt = Packet::from_body(
        "kdeconnect.future_v99.experimental",
        &json!({ "payload": [1, 2, 3], "unknown": { "nested": true } }),
    )?;
    for i in 0..250 {
        let d1 = host.dispatch(&move_pkt).await;
        assert!(d1.errors.is_empty(), "iter {i}: {d1:?}");
        let d2 = host.dispatch(&future_pkt).await;
        assert!(d2.errors.is_empty(), "iter {i}: {d2:?}");
    }
    assert_eq!(mock.input_events().len(), 250);

    let telemetry = host.telemetry();
    let panicker_slot = telemetry
        .plugins
        .iter()
        .find(|s| s.name == "adversarial_panicker")
        .ok_or("missing panicker slot")?;
    assert!(!panicker_slot.healthy);
    assert!(telemetry
        .plugins
        .iter()
        .filter(|s| s.name != "adversarial_panicker")
        .all(|s| s.healthy));

    // Disconnect cleanup still reaches the faulted plugin.
    let _ = host.on_disconnect().await;
    assert_eq!(disconnect_runs.load(Ordering::SeqCst), 1);
    Ok(())
}

struct XorShift64(u64);

impl XorShift64 {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn fill(&mut self, out: &mut [u8]) {
        for chunk in out.chunks_mut(8) {
            let bytes = self.next_u64().to_le_bytes();
            for (dst, src) in chunk.iter_mut().zip(bytes) {
                *dst = src;
            }
        }
    }
}

#[test]
fn deterministic_prng_fuzzes_filenames_urls_vcards_and_frames_across_2000_inputs() {
    let mut rng = XorShift64(0x5EED_CAFE_F00D_D00D);
    let mut buf = vec![0u8; 512];
    let prefixes = [
        "CON",
        "NUL .txt",
        "COM1",
        "LPT9",
        "../../",
        r"C:\Temp\",
        "invoice.pdf:Zone.Identifier",
        "https://",
        "http://example.com/",
        "mailto:",
        "BEGIN:VCARD\r\nFN:",
    ];

    for iter in 0..2_000usize {
        let len = (rng.next_u64() as usize) % 384;
        rng.fill(&mut buf[..len]);

        // 1. Frame decode never panics on arbitrary random bytes.
        let _ = frame::decode(&buf[..len]);

        // 2. Mix adversarial prefixes with random UTF-8/lossy tails and verify filename/URL/vCard invariants.
        let prefix = prefixes[iter % prefixes.len()];
        let candidate = format!("{prefix}{}", String::from_utf8_lossy(&buf[..len]));

        if let Some(clean) = sanitize_share_filename(&candidate) {
            assert!(!clean.is_empty());
            assert!(clean.len() <= 239);
            assert_ne!(clean, ".");
            assert_ne!(clean, "..");
            assert!(!clean.ends_with('.'));
            assert!(!clean.ends_with(char::is_whitespace));
            assert!(!clean.chars().any(|c| {
                c.is_control() || matches!(c, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')
            }));
        }

        if is_safe_share_url(&candidate) {
            assert!(candidate.len() <= 8192);
            assert_eq!(candidate.trim(), candidate);
            assert!(!candidate.chars().any(char::is_control));
        }

        let summary = handfast_plugins::contacts::parse_vcard_summary("uid-fuzz", &candidate);
        assert_eq!(summary.uid, "uid-fuzz");
        assert!(!summary.full_name.is_empty());
    }
}
