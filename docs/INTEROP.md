# Interoperability verification

This document separates what automated CI proves from what has been verified against official KDE Connect clients on real hardware.

## Automated CI vs live hardware

| Area | Automated in CI | Live hardware status |
| --- | --- | --- |
| Wire framing and `Packet.id` | Verified (`handfast-proto`, `handfast-testkit`) | Windows 11 x64 <-> Android 1.37.6 / 1.37.8 verified; Linux and `kdeconnect-kde` string IDs unverified |
| TLS 1.2/1.3, certs, CN, and pinning | Verified (`handfast-net`, `handfast-testkit`) | Windows 11 x64 <-> Android 1.37.6 / 1.37.8 verified (TLS 1.2 ECDSA, restart and force-stop reconnect); TLS 1.3 / RSA unverified |
| v7/v8 pairing and 8-char SAS key | Verified (`handfast-net`, `handfast-daemon`) | Windows 11 x64 <-> Android 1.37.6 verified; Linux and `kdeconnect-kde` unverified |
| Payload TLS file, text, and URL share | Verified (`handfast-testkit`, `handfast-daemon`) | Windows 11 x64 <-> Android 1.37.6 verified; >100 MiB, multi-file batches, and Linux unverified |
| Plugins and desktop adapters | Verified with unit, mock, and OS tests | Windows 11 x64 <-> Android 1.37.6 / 1.37.8 partially verified (see below and [PARITY.md](PARITY.md)) |

## Recorded live hardware runs

### Windows 11 x64 <-> KDE Connect Android 1.37.8 (2026-12-30)

Tested on a Redmi Note 12 (`23021RAAEG`, LAN) against an isolated copy of `state.db` with `RUST_LOG=debug`:

- **Force-stop and relaunch recovery**: Initial connect completed in 262 ms. Three consecutive Android `am force-stop` and relaunch cycles reconnected in 727 ms, 742 ms, and 734 ms with zero spurious replacement probes.
- **Bi-directional clipboard**: Four event-driven `WM_CLIPBOARDUPDATE` PC to phone clipboard pushes delivered in 61 to 78 ms and were confirmed on Android via `WRITE_CLIPBOARD` appops, with zero post-write echoes and zero clipboard bodies logged at `RUST_LOG=debug`.

### Windows 11 x64 <-> KDE Connect Android 1.37.6

Tested over LAN alongside an active VPN virtual adapter:

- **Discovery, TLS 1.2, and pairing**: Directed subnet broadcast reached Android in under 1 s, TLS 1.2 ECDSA connected and survived daemon restarts without re-pairing, and v8 pairing produced an exact 8-character uppercase hex `verificationKey` match.
- **Share and plugins**: Bidirectional SHA-256 file share (46 B, 66 B, 256 KiB), URL share, text share, bidirectional ping, ring (`handfast ring`), phone to desktop clipboard, battery, connectivity report, mousepad pointer via Win32 `SendInput`, `remote mpris-list`, and `remote sftp` (verified `SSH-2.0-APACHE-SSHD` banner with redacted credentials) all passed.

### Remaining unverified hardware cases

- Linux host adapters (Wayland and X11) and `kdeconnect-kde` desktop peers (TLS 1.3 and string `Packet.id`).
- Transfers over 100 MiB, multi-file batches, mid-transfer cancel on hardware, reject/unpair/changed-certificate flows on hardware, notification reply/dismiss, SMS, RunCommand, and workstation lock trigger.

## Running a manual hardware test

Use disposable directories so live user state and downloads are never touched:

```sh
RUST_LOG=debug ./target/release/handfast daemon \
  --data-dir /tmp/handfast-interop \
  --incoming-dir /tmp/handfast-interop-incoming
```

On Windows, allow private-network UDP 1716 and TCP 1716-1764 via `Handfast.exe service install`. On Linux with `ufw`, allow `1716/udp` and `1716:1764/tcp`.

Check before signing off a hardware test:

1. Discovery, TLS handshake, 8-character SAS match, restart reconnect, and force-stop relaunch reconnect.
2. Inbound and outbound file share (regular, 0-byte, duplicate filename, >100 MiB, cancelled), text share, and URL share (including rejection of `file://` and `javascript:`).
3. Bidirectional clipboard sync with zero echo loops and zero clipboard, text, URL, or credential bodies in `RUST_LOG=debug` logs.

When filing an interop bug, include the `RUST_LOG=debug` daemon log, peer log (`adb logcat` or `journalctl --user -u kdeconnectd`), `handfast status --json`, and peer versions. Never attach `state.db`, because it holds the TLS private key.
