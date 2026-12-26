//! The 31-plugin KDE Connect roster and the implemented plugins.
//!
//! Only plugins marked `PluginStatus::Implemented` are created by [`registry`]
//! and advertised in identity capabilities. The full roster is available from
//! [`metas`] for the parity matrix, the CLI and future work.

#![deny(missing_docs)]

pub mod battery;
pub mod clipboard;
pub mod connectivity_report;
pub mod contacts;
pub mod digitizer;
pub mod findmyphone;
pub mod findthisdevice;
pub mod lockdevice;
pub mod mmtelephony;
pub mod mousepad;
pub mod mpriscontrol;
pub mod mprisremote;
pub mod notifications;
pub mod pausemusic;
pub mod ping;
pub mod presenter;
pub mod remotecommands;
pub mod remoteinput;
pub mod remotesystemvolume;
pub mod roster;
pub mod runcommand;
pub mod screensaver_inhibit;
pub mod sendnotifications;
pub mod sftp;
pub mod share;
pub mod shareinputdevices;
pub mod shareinputdevicesremote;
pub mod sms;
pub mod systemvolume;
pub mod telephony;
pub mod virtualmonitor;

pub(crate) mod helpers {
    use handfast_proto::Packet;
    use handfast_runtime::PluginError;
    use serde_json::{Map, Value};

    #[inline]
    pub(crate) fn packet_from_map(
        ptype: &'static str,
        body: Map<String, Value>,
    ) -> Result<Packet, PluginError> {
        Packet::from_map(ptype, body).map_err(|error| PluginError::InvalidPacket(error.to_string()))
    }

    #[inline]
    pub(crate) fn packet_empty(ptype: &'static str) -> Result<Packet, PluginError> {
        packet_from_map(ptype, Map::new())
    }

    #[inline]
    pub(crate) fn packet_bool(
        ptype: &'static str,
        key: &'static str,
        value: bool,
    ) -> Result<Packet, PluginError> {
        let mut map = Map::with_capacity(1);
        map.insert(key.to_string(), Value::Bool(value));
        packet_from_map(ptype, map)
    }

    #[inline]
    pub(crate) fn packet_str(
        ptype: &'static str,
        key: &'static str,
        value: String,
    ) -> Result<Packet, PluginError> {
        let mut map = Map::with_capacity(1);
        map.insert(key.to_string(), Value::String(value));
        packet_from_map(ptype, map)
    }

    #[inline]
    pub(crate) fn packet_str_opt(
        ptype: &'static str,
        key: &'static str,
        value: Option<&str>,
    ) -> Result<Packet, PluginError> {
        match value {
            Some(text) => packet_str(ptype, key, text.to_string()),
            None => packet_empty(ptype),
        }
    }
}

use handfast_runtime::{PluginMeta, Registry};

pub use battery::{BatteryFactory, BatteryPlugin};
pub use clipboard::{ClipboardFactory, ClipboardPlugin};
pub use connectivity_report::{ConnectivityReportFactory, ConnectivityReportPlugin};
pub use contacts::{ContactsFactory, ContactsPlugin};
pub use digitizer::{DigitizerFactory, DigitizerPlugin, DigitizerSession};
pub use findmyphone::{FindMyPhoneFactory, FindMyPhonePlugin};
pub use findthisdevice::{FindThisDeviceFactory, FindThisDevicePlugin};
pub use lockdevice::{LockDeviceFactory, LockDevicePlugin};
pub use mmtelephony::{MmTelephonyEvent, MmTelephonyFactory, MmTelephonyPlugin};
pub use mousepad::{MousepadFactory, MousepadPlugin};
pub use mpriscontrol::{MprisControlFactory, MprisControlPlugin};
pub use mprisremote::{MprisRemoteFactory, MprisRemotePlugin, RemoteError};
pub use notifications::{NotificationsFactory, NotificationsPlugin};
pub use pausemusic::{PauseMusicFactory, PauseMusicPlugin};
pub use ping::{PingFactory, PingPlugin};
pub use presenter::{PresenterFactory, PresenterPlugin};
pub use remotecommands::{
    RemoteCommand, RemoteCommandError, RemoteCommandsFactory, RemoteCommandsPlugin,
};
pub use remoteinput::{
    RemoteControlFactory, RemoteControlPlugin, RemoteInputError, RemoteKeyboardFactory,
    RemoteKeyboardPlugin,
};
pub use remotesystemvolume::{
    RemoteSystemVolumeFactory, RemoteSystemVolumePlugin, RemoteVolumeError,
};
pub use runcommand::{
    parse_commands, ConfiguredCommand, RunCommandError, RunCommandFactory, RunCommandPlugin,
};
pub use screensaver_inhibit::{ScreensaverInhibitFactory, ScreensaverInhibitPlugin};
pub use sendnotifications::{
    OutgoingNotification, SendNotificationsFactory, SendNotificationsPlugin,
};
pub use sftp::{
    DesktopSftpServer, SftpFactory, SftpPlugin, SftpRemoteSession, SftpServer, SftpStart,
};
pub use share::{ShareFactory, SharePlugin};
pub use shareinputdevices::{ShareInputDevicesFactory, ShareInputDevicesPlugin};
pub use shareinputdevicesremote::{
    ShareInputDevicesRemoteFactory, ShareInputDevicesRemotePlugin, ShareState,
};
pub use sms::{Conversation, Message, SmsAttachment, SmsFactory, SmsPlugin};
pub use systemvolume::{SystemVolumeFactory, SystemVolumePlugin};
pub use telephony::{IncomingCall, TelephonyFactory, TelephonyPlugin};
pub use virtualmonitor::{RequestedDisplay, VirtualMonitorFactory, VirtualMonitorPlugin};

/// Build the registry of implemented plugins.
#[must_use]
pub fn registry() -> Registry {
    registry_with_sftp(None)
}

/// Build the registry with an SFTP serving backend.
///
/// `sftp` is the one plugin whose behaviour depends on a host-wide resource
/// (an `sshd` process and a port), so the backend is passed in rather than
/// discovered by the plugin.
#[must_use]
pub fn registry_with_sftp(server: Option<std::sync::Arc<dyn sftp::SftpServer>>) -> Registry {
    Registry::new(vec![
        Box::new(ping::PingFactory),
        Box::new(battery::BatteryFactory),
        Box::new(clipboard::ClipboardFactory),
        Box::new(connectivity_report::ConnectivityReportFactory),
        Box::new(pausemusic::PauseMusicFactory),
        Box::new(share::ShareFactory),
        Box::new(mpriscontrol::MprisControlFactory),
        Box::new(mprisremote::MprisRemoteFactory),
        Box::new(notifications::NotificationsFactory),
        Box::new(findthisdevice::FindThisDeviceFactory),
        Box::new(systemvolume::SystemVolumeFactory),
        Box::new(screensaver_inhibit::ScreensaverInhibitFactory),
        Box::new(lockdevice::LockDeviceFactory),
        Box::new(presenter::PresenterFactory),
        Box::new(mousepad::MousepadFactory),
        Box::new(remoteinput::RemoteControlFactory),
        Box::new(remoteinput::RemoteKeyboardFactory),
        Box::new(findmyphone::FindMyPhoneFactory),
        Box::new(remotesystemvolume::RemoteSystemVolumeFactory),
        Box::new(sendnotifications::SendNotificationsFactory),
        Box::new(remotecommands::RemoteCommandsFactory),
        Box::new(runcommand::RunCommandFactory),
        Box::new(match server {
            Some(server) => sftp::SftpFactory::with_server(server),
            None => sftp::SftpFactory::new(),
        }),
        Box::new(digitizer::DigitizerFactory),
        Box::new(shareinputdevices::ShareInputDevicesFactory),
        Box::new(shareinputdevicesremote::ShareInputDevicesRemoteFactory),
        Box::new(contacts::ContactsFactory),
        Box::new(sms::SmsFactory),
        Box::new(telephony::TelephonyFactory),
        Box::new(mmtelephony::MmTelephonyFactory),
        Box::new(virtualmonitor::VirtualMonitorFactory),
    ])
}

/// The full KDE Connect plugin roster, including planned plugins.
#[must_use]
pub fn metas() -> &'static [&'static PluginMeta] {
    roster::ALL
}

#[cfg(test)]
mod tests {
    use handfast_desktop::MockDesktop;
    use handfast_proto::{types, DeviceId, DeviceName, DeviceType};
    use handfast_runtime::{Device, DeviceHost, PluginConfig};

    use super::registry;

    fn device() -> Device {
        Device::new(
            DeviceId::generate(),
            DeviceName::new("Test"),
            DeviceType::Desktop,
        )
    }

    #[test]
    fn share_is_advertised_only_with_files_adapter() {
        let registry = registry();

        let without_files = MockDesktop::new();
        let capabilities = registry.capabilities(&without_files.desktop()).unwrap();
        assert!(!capabilities.accepts(types::SHARE_REQUEST));
        assert!(!capabilities.accepts(types::SHARE_REQUEST_UPDATE));
        assert!(!DeviceHost::new(device(), &registry, without_files.desktop()).is_enabled("share"));

        let with_files = MockDesktop::with_files().unwrap();
        let capabilities = registry.capabilities(&with_files.desktop()).unwrap();
        assert!(capabilities.accepts(types::SHARE_REQUEST));
        assert!(capabilities.accepts(types::SHARE_REQUEST_UPDATE));
        assert!(DeviceHost::new(device(), &registry, with_files.desktop()).is_enabled("share"));
    }

    #[test]
    fn runcommand_is_enabled_but_its_allowlist_defaults_to_empty() {
        // The plugin is advertised so a phone can see it, but with no config
        // it must not execute anything. Both halves matter: hiding the plugin
        // would be a capability lie, and an unconfigured allowlist that
        // matched everything would be a remote shell.
        let mock = MockDesktop::new();
        let capabilities = registry().capabilities(&mock.desktop()).unwrap();
        assert!(capabilities.accepts(types::RUNCOMMAND_REQUEST));
        let empty = PluginConfig::new();
        assert!(empty.get_list("runcommand", "commands").is_empty());
    }

    #[test]
    fn mpris_remote_needs_no_local_media_adapter_while_mpris_control_does() {
        let registry = registry();

        // `mprisremote` controls the remote phone's player and touches no local
        // media adapter, whereas `mpriscontrol` controls this desktop's player.
        let mock = MockDesktop::new();
        let mut without_media = mock.desktop();
        without_media.media = None;
        let capabilities = registry.capabilities(&without_media).unwrap();
        assert!(capabilities.accepts(types::MPRIS));
        assert!(!capabilities.accepts(types::MPRIS_REQUEST));
        let host = DeviceHost::new(device(), &registry, without_media);
        assert!(host.is_enabled("mprisremote"));
        assert!(!host.is_enabled("mpriscontrol"));

        let with_media = mock.desktop();
        let capabilities = registry.capabilities(&with_media).unwrap();
        assert!(capabilities.accepts(types::MPRIS));
        assert!(capabilities.accepts(types::MPRIS_REQUEST));
        let host = DeviceHost::new(device(), &registry, with_media);
        assert!(host.is_enabled("mprisremote"));
        assert!(host.is_enabled("mpriscontrol"));
    }

    #[tokio::test]
    async fn every_golden_vector_dispatches_cleanly_with_full_mock_desktop() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../handfast-testkit/tests/vectors");
        let registry = registry();
        let mock = MockDesktop::with_files().unwrap();
        let mut host = DeviceHost::new(device(), &registry, mock.desktop());

        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let bytes = std::fs::read(&path).unwrap();
            let packet: handfast_proto::Packet = serde_json::from_slice(&bytes).unwrap();
            let dispatch = host.dispatch(&packet).await;
            assert!(
                dispatch.errors.is_empty(),
                "vector {:?} failed dispatch: {:?}",
                path.file_name(),
                dispatch.errors
            );
        }
    }

    #[tokio::test]
    async fn full_telemetry_snapshot_and_all_new_outbound_actions_work_end_to_end() {
        use handfast_proto::Packet;
        use handfast_runtime::{PluginAction, RemoteClickButton};
        use serde_json::json;

        let registry = registry();
        let mock = MockDesktop::with_files().unwrap();
        let mut host = DeviceHost::new(device(), &registry, mock.desktop());
        let _ = host.on_connect().await;

        // Feed representative peer packets across all telemetry-bearing plugins.
        for (ptype, body) in [
            (
                types::BATTERY,
                json!({ "currentCharge": 76, "isCharging": true, "thresholdEvent": 0 }),
            ),
            (
                types::CONNECTIVITY_REPORT,
                json!({
                    "signalStrengths": {
                        "1": { "networkType": "5G", "signalStrength": 4 }
                    }
                }),
            ),
            (
                types::MPRIS,
                json!({
                    "playerList": ["Spotify"],
                    "player": "Spotify",
                    "title": "Rustacean Groove",
                    "artist": "Ferris",
                    "album": "Borrow Checker",
                    "isPlaying": true,
                    "pos": 12000,
                    "length": 180000,
                    "volume": 80,
                    "canSeek": true
                }),
            ),
            (
                types::SYSTEMVOLUME,
                json!({
                    "sinkList": [{
                        "name": "media",
                        "description": "Media volume",
                        "volume": 65,
                        "maxVolume": 100,
                        "muted": false,
                        "enabled": true
                    }]
                }),
            ),
            (
                types::RUNCOMMAND,
                json!({
                    "commandList": {
                        "ring_bell": { "name": "Ring Bell", "command": "echo bell" }
                    }
                }),
            ),
            (
                types::NOTIFICATION,
                json!({
                    "id": "notif-42",
                    "appName": "Signal",
                    "title": "Alice",
                    "text": "Are you free?",
                    "isClearable": true,
                    "requestReplyId": "reply-42",
                    "actions": ["Mark read", "Archive"]
                }),
            ),
            (
                types::SMS_MESSAGES,
                json!({
                    "messages": [{
                        "_id": 101,
                        "thread_id": 7,
                        "addresses": [{ "address": "+15550199" }],
                        "body": "Lunch at noon?",
                        "date": 1700000123000_i64,
                        "type": 1,
                        "attachments": [{
                            "part_id": 3,
                            "mime_type": "image/jpeg",
                            "unique_identifier": "photo.jpg"
                        }]
                    }]
                }),
            ),
            (
                types::CONTACTS_RESPONSE_VCARDS,
                json!({
                    "uids": ["c1"],
                    "c1": "BEGIN:VCARD\r\nVERSION:2.1\r\nFN;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:Ada=20Lovelace\r\nTEL;CELL:+15550100\r\nEMAIL:ada@example.org\r\nEND:VCARD\r\n"
                }),
            ),
            (
                types::SFTP,
                json!({
                    "ip": "192.168.1.2",
                    "port": 1739,
                    "user": "kdeconnect",
                    "password": "ephemeral-secret-pw",
                    "path": "/storage/emulated/0",
                    "multiPaths": ["/storage/emulated/0"],
                    "pathNames": ["Internal storage"]
                }),
            ),
            (types::LOCK, json!({ "isLocked": true })),
            (types::MOUSEPAD_KEYBOARDSTATE, json!({ "state": true })),
            (types::SHAREINPUTDEVICES, json!({ "share": true })),
        ] {
            let pkt = Packet::new(ptype, body).unwrap();
            let out = host.dispatch(&pkt).await;
            assert!(out.errors.is_empty(), "dispatch {ptype}: {:?}", out.errors);
        }

        let snap = host.telemetry();
        assert_eq!(snap.plugins.len(), 31);
        assert!(snap.plugins.iter().all(|slot| slot.healthy));
        assert_eq!(snap.battery.as_ref().and_then(|b| b.charge), Some(76));
        assert_eq!(
            snap.connectivity
                .as_ref()
                .map(|c| c.subscriptions[0].network_type.as_str()),
            Some("5G")
        );
        assert_eq!(snap.players.len(), 1);
        assert_eq!(snap.players[0].album.as_deref(), Some("Borrow Checker"));
        assert_eq!(snap.sinks.len(), 1);
        assert_eq!(snap.commands.len(), 1);
        assert_eq!(snap.commands[0].command, "echo bell");
        assert_eq!(snap.notifications.len(), 1);
        assert_eq!(snap.notifications[0].actions, vec!["Mark read", "Archive"]);
        assert_eq!(snap.sms.conversations.len(), 1);
        assert_eq!(snap.sms.messages.len(), 1);
        assert_eq!(snap.sms.messages[0].attachments.len(), 1);
        assert_eq!(snap.contacts.contacts.len(), 1);
        assert_eq!(snap.contacts.contacts[0].full_name, "Ada Lovelace");
        assert_eq!(snap.contacts.contacts[0].phones, vec!["+15550100"]);
        assert_eq!(snap.contacts.contacts[0].emails, vec!["ada@example.org"]);
        assert!(snap.sftp.running);
        assert_eq!(snap.sftp.port, Some(1739));
        // Confirm password is never serialized inside DeviceTelemetry JSON!
        let snap_json = serde_json::to_string(&snap).unwrap();
        assert!(!snap_json.contains("ephemeral-secret-pw"));
        // On-demand credentials retrieve the password cleanly.
        let creds = host.sftp_credentials().expect("sftp credentials present");
        assert_eq!(creds.password, "ephemeral-secret-pw");
        assert_eq!(snap.peer_locked, Some(true));
        assert!(snap.remote_keyboard_ready);
        assert!(snap.input_share_granted);

        // Verify all new outbound PluginAction variants emit expected wire packets.
        for action in [
            PluginAction::RemoteMove { dx: 15, dy: -8 },
            PluginAction::RemoteClick {
                button: RemoteClickButton::Single,
            },
            PluginAction::RemoteClick {
                button: RemoteClickButton::Right,
            },
            PluginAction::RemoteScroll { dx: 0, dy: -3 },
            PluginAction::RemoteKeyPress {
                key: "a".to_string(),
                special_key: None,
                shift: false,
                ctrl: true,
                alt: false,
                super_key: false,
            },
            PluginAction::RemoteCommandsList,
            PluginAction::RemoteVolumeRequestSinks,
            PluginAction::RemoteLock { lock: true },
            PluginAction::PresenterPointer {
                dx_milli: 250,
                dy_milli: -125,
            },
            PluginAction::PresenterStop,
        ] {
            let res = host.act(&action).await;
            assert!(
                res.errors.is_empty(),
                "action {action:?} failed: {:?}",
                res.errors
            );
            assert_eq!(res.packets.len(), 1, "action {action:?} emitted 1 packet");
        }
    }
}
