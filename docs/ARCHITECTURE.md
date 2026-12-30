# Architecture

Handfast is a clean-room Rust implementation of the KDE Connect v7/v8 protocol for Linux and Windows desktops. One Tokio workspace serves the daemon, CLI, C-ABI bridge, Linux Rune studio, and Windows WinUI 3 studio.

## Wire contract

- LAN packets are UTF-8 JSON lines terminated by `\n`, capped at 1 MiB (512 KiB for hello and encrypted identity). `Packet.id` sends monotonic Unix-ms integers and accepts integers or base-10 numeric strings on receive.
- UDP discovery listens on port 1716 and broadcasts to active non-loopback IPv4 subnets plus `255.255.255.255:1716`.
- TCP control links listen on `1716-1764`. Payload transfers open a second mutual-TLS connection on `1739-1764`.
- TLS 1.2 and TLS 1.3 use self-signed certificates whose CN matches `deviceId`, pinned by SHA-256 fingerprint. Plaintext hello `deviceId`, certificate CN, and post-TLS encrypted identity `deviceId` must all match (CVE-2025-66270 defense).
- `handfast-testkit` verifies the wire contract independently with 44 golden vectors and standalone wire, TLS, and payload peers.

## Workspace layout

| Crate | Responsibility | Must not depend on |
| --- | --- | --- |
| `handfast-proto` | Packet model, framing, identity, capabilities, pairing, and share bodies | networking, desktop |
| `handfast-net` | UDP discovery, TCP/TLS links, link manager, v7/v8 `PairingSession`, payload TLS | plugins, desktop |
| `handfast-runtime` | `Plugin` trait, `PluginAction`, `PluginConfig`, `Registry`, `DeviceHost` | concrete plugins |
| `handfast-plugins` | All 31 KDE Connect plugins and roster | daemon, UI |
| `handfast-desktop` | Desktop adapter traits, `DesktopChangeWatch`, `ClipboardCoordinator`, Linux and Win32/WinRT adapters, `LocalFiles`, `winacl`, mock backend | protocol |
| `handfast-store` | `redb` ACID tables (`devices_v1`, `plugin_state_v1`, `settings_v1`, `identity_v1`) | runtime |
| `handfast-testkit` | Independent wire/TLS/payload peers, 44 golden vectors, self-test CLI | production codec (dev-dep only) |
| `handfast-daemon` | `handfast` daemon, `DaemonState`, `DeviceSession`, `TransferRunner`, `embedded` in-process supervisor, `InstallLayout`, `StudioClient`, `ControlClient`/`ControlPool`, CLI, service, updater, Linux Rune GUI | — |
| `handfast-ffi` | Windows C-ABI JSON bridge (`handfast_daemon.dll`) over `handfast-daemon::studio_client` | protocol internals |
| `ui/winui` | Native Windows 11 WinUI 3 (.NET 10 NativeAOT, Windows App SDK 2.x) single-binary `Handfast.exe` calling `handfast_daemon.dll` | protocol internals |
| `ui/winui-tests` | Headless `.NET 10` controller, parser, and action tests | live XAML window |
| `xtask` | `check`, `build`, `bump-version`, `.deb`/`.rpm`/`.pkg.tar.zst`/`.msi`/portable packaging, `SHA256SUMS` | runtime |
| `fuzz` | Standalone `cargo-fuzz` workspace (6 targets) | — |

## Runtime model

```text
UDP discovery (1716) -> handfast-net (LinkManager, PeerScheduler, TLS, PairingSession)
                             |
                             v
                       handfast-daemon (DaemonState, DeviceSession, TransferRunner)
                             |
                             v
                       handfast-runtime (DeviceHost: 5 s timeout, panic isolation, deadlines)
                         /       \
                        v         v
             handfast-plugins   handfast-desktop (Linux tools / Win32 + WinRT)
```

One `handfast` process runs the daemon on a single-threaded Tokio runtime with a bounded blocking pool for `redb` and disk I/O. Desktop sessions on both Windows and Linux embed that daemon runtime in-process via `embedded::ensure_running`, attaching cleanly if an external daemon is already answering on the Control Channel:

- **Discovery and reconnect**: `PeerScheduler` manages per-peer dial backoff, stale link probes, and idle TTL eviction with clock-injected admission in `handfast-net`. Outbound UDP broadcasts pause while any peer link is active so Android's `LanLinkProvider` does not tear down active sessions. Inbound UDP announcements stay active so new peers connect immediately, paired peers use a fast 1 to 5 s backoff with a bounded burst of 2 inbound attempts per rate window, and rediscovery probes stale active paired links after endpoint change or 25 s of silence.
- **State and sessions**: `DaemonState` owns `PeerRegistry`, connected device summaries, active transfers, and snapshot caches so every state mutation advances `state_revision` automatically. `DeviceSession` starts through one `SessionOptions` struct and `SessionHandle` routes all bounded RPCs through one timeout-oneshot helper.
- **Pairing and trust**: `pairing::{pin_peer, unpin_peer}` is the sole writer of certificate pins across `state.db` and `LinkManagerHandle`, with rollback if live pinning fails. Unpaired links cap at 42, idle-close after 60 s, and accept only `kdeconnect.pair`.
- **Plugins and clipboard**: `DeviceHost` enforces a 5 s timeout and panic isolation on every plugin call, and checks explicit `Plugin::is_tick_urgent()` declarations when reconciling event-driven sleep intervals. Only fatal faults (`PluginPanicked`, `PluginTimedOut`, `UnsupportedDesktop`) disable a plugin. On Windows, one hidden top-level `Win32DesktopHost` thread (`HandfastDesktopHostClass`) handles both `WM_CLIPBOARDUPDATE`/`WM_POWERBROADCAST`/`WM_DISPLAYCHANGE` push events and serialized `OpenClipboard` I/O with progressive backoff, while `ClipboardCoordinator` tracks host-wide provenance and timestamps across sessions and reconnects.
- **Storage and logs**: `state.db` (`redb`) uses a 512 KiB page cache and compacts on startup above 2 MiB (or on demand via `handfast doctor --compact-store`). `RotatingLogWriter` rotates `handfast.log` at 5 MiB. Integration tests set `HANDFAST_HEADLESS_DESKTOP=1`.

## Local control IPC and desktop studios

- **Control channel**: Unix domain socket (`$XDG_RUNTIME_DIR/handfast/handfast.sock`, mode `0600`, UID verified) or Windows per-`data_dir` named pipe (`\\.\pipe\handfast-<SID>-<hash16>`, single-user SDDL DACL). Framing is 4-byte big-endian length + JSON capped at 4 MiB over keep-alive connections with revision-gated `GuiSnapshotIfChanged` and cached static `roster_plugins` metadata keyed by `roster_revision`.
- **Shared studio client**: `StudioClient` behind an injectable `ControlPort` seam owns Control Channel RPCs, in-process daemon lifecycle, autostart and firewall queries, updates, doctor, prefs, log tailing, `TraySnapshot` derivation, 31-plugin override resolution, and symlink-safe folder share expansion for both the Linux Rune studio and the Windows C-ABI bridge.
- **Windows single binary and single process**: `%LOCALAPPDATA%\Handfast\Handfast.exe` runs the WinUI 3 desktop studio, Win32 `Shell_NotifyIconW` tray, embedded background daemon, and CLI from one process and one Windows Defender Firewall identity. `HandfastBridge` implements `IDaemonBackend` directly using source-generated `BridgeJsonContext` with zero-allocation unchanged snapshot parsing, CLI and daemon commands dispatch straight into `handfast_daemon.dll` before WinRT/XAML loads, and `--minimized` defers XAML window creation until opened.
- **Linux Rune studio**: Compiled only under `cfg(not(windows))` with `--features gui`. Runs the daemon in-process via `embedded::ensure_running`, shuts it down cleanly on exit via `embedded::shutdown_all`, and renders via Vulkan with `cpu-boot` fallback on Wayland and X11, D-Bus `StatusNotifierItem` tray, XDG Desktop Portal pickers, and AT-SPI2 accessibility.

## Security invariants

- Workspace denies `unsafe_code`; small `#[allow(unsafe_code)]` blocks with `// SAFETY:` comments are confined to OS FFI modules.
- Windows state and incoming directories enforce single-user protected DACLs and reject reparse points/junctions.
- Incoming share and SMS filenames strip path traversal, NTFS alternate data streams, control/bidi characters, and Windows reserved device names.
- Self-updates restrict every redirect hop to GitHub HTTPS port 443, verify `SHA256SUMS`, and run Authenticode whole-chain revocation checks on Windows.
- Linux systemd user units set `NoNewPrivileges`, `LockPersonality`, `RestrictRealtime`, `RestrictSUIDSGID`, `RestrictAddressFamilies`, and `SystemCallArchitectures=native`.

See [PARITY.md](PARITY.md) for the 31-plugin matrix, [INTEROP.md](INTEROP.md) for live hardware verification, [RELEASING.md](RELEASING.md) for packaging and releases, and [SECURITY.md](../SECURITY.md) for the threat model.
