# Real-Client KDE Connect Interoperability Test Plan

This document defines the manual interoperability test plan between Handfast
(Linux and Windows hosts) and official KDE Connect peers (**KDE Connect
Android** and **`kdeconnect-kde` Desktop**).

## Verification Boundary: Automated CI vs. Live Hardware

Be explicit about what CI proves and what requires real hardware:

| Layer | Automated in CI (`handfast-testkit` + workspace tests) | Live Official Clients (Android / `kdeconnect-kde`) |
| --- | --- | --- |
| Wire framing & `Packet.id` (integer + string) | Verified (`handfast-proto`, `handfast-testkit self-test`) | **Windows 11 x64 <-> KDE Connect Android 1.37.6 verified** (integer IDs); Linux & `kdeconnect-kde` string IDs **unverified** |
| TLS 1.2 / 1.3, ECDSA & RSA certs, CN & pin checks | Verified (`handfast-net`, `handfast-testkit tls-self-test`) | **Windows 11 x64 <-> KDE Connect Android 1.37.6 verified** (TLS 1.2 ECDSA, cert pinning & restart reconnect); TLS 1.3 / RSA & Linux **unverified** |
| Pairing state machine, timeout, rollback, 8-char SAS key | Verified (`handfast-net`, `handfast-daemon`) | **Windows 11 x64 <-> KDE Connect Android 1.37.6 verified** (v8 pairing & exact 8-char SAS match); Linux & `kdeconnect-kde` **unverified** |
| Payload TLS 1.2 / 1.3, atomic save, queue cap, outbound share | Verified (`handfast-testkit payload-self-test`, `handfast-daemon` tests) | **Windows 11 x64 <-> KDE Connect Android 1.37.6 verified** (bidirectional SHA-256 file share, text & URL share); >100 MiB / multi-file batch / Linux **unverified** |
| Plugin packet encoding/decoding & desktop adapters | Verified with mock/unit/OS tests (`handfast-plugins`, `handfast-desktop`) | **Partially verified on Windows 11 x64 <-> KDE Connect Android 1.37.6** (see [Recorded Live Hardware Runs](#recorded-live-hardware-runs) and [docs/PARITY.md](PARITY.md)); Linux & `kdeconnect-kde` **unverified** |

A green CI run proves Handfast's codec, TLS roles, pairing state machine,
payload mover, and local desktop adapters against the independent
`handfast-testkit` peer. It does **not** prove end-to-end interoperability with
real Android or `kdeconnect-kde` binaries. Run the checklists below on physical
hardware before declaring full release interoperability across all platforms.

## Recorded Live Hardware Runs

### Windows 11 x64 <-> Official KDE Connect Android `1.37.6`

Verified live over LAN (including with a simultaneous VPN virtual interface
active alongside private Ethernet):

- **Discovery & stable TLS 1.2 session**: Directed subnet UDP broadcast reached
  Android within <1 s; TLS 1.2 (`TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256`)
  completed and persisted cleanly across daemon restart via `state.db` with
  zero re-pairing prompt. Suppressing outbound UDP broadcasts while
  `active_links() > 0` eliminated 65-second replacement reconnects from Android's
  `LanLinkProvider` and sustained uninterrupted multi-minute uptime on a single
  socket.
- **Protocol v8 Pairing & 8-char SAS**: Outbound pairing produced a
  character-for-character matching 8-character uppercase hex `verificationKey`
  on both Windows and Android.
- **Bidirectional Ping & FindMyPhone / FindThisDevice**: Windows -> Android ping
  notification and alarm ring (`handfast ring`), plus Android -> Windows ping
  and ring delivering native Windows 11 Action Center Toasts via WinRT
  `ToastNotificationManager`.
- **Bidirectional File, Text & URL Share**: Windows -> Android (46 B & 256 KiB)
  and Android -> Windows (66 B) TLS payload transfers (`1739..1764`) matched
  bit-for-bit on SHA-256; Windows -> Android URL share opened in the Android
  browser; Android -> Windows text share applied to the Win32 clipboard with
  bodies redacted from logs.
- **Clipboard, Battery, Connectivity, Mousepad & Remote Actions**: Phone ->
  Windows clipboard sync (log-redacted), phone battery updates (with
  battery-less desktop omitting outbound `-1%`), dual-SIM cellular connectivity
  reports, live touchpad cursor movement via Win32 `SendInput`,
  `remote mpris-list` round-trip, and `remote sftp` (Android SFTP server started
  on port 1739 with verified `SSH-2.0-APACHE-SSHD` banner and redacted
  credentials).
- **Still unverified on live hardware**: Linux host adapters, `kdeconnect-kde`
  desktop (TLS 1.3 & string `Packet.id`), >100 MiB and multi-file batch share,
  reject/unpair/changed-cert flows on hardware, notifications reply/dismiss,
  SMS, RunCommand, Lock trigger (intentionally skipped to preserve desktop
  session), and remaining desktop-to-desktop plugins.

## Prerequisites

- **Handfast host**: Linux (Wayland or X11) and/or Windows 11.
  - Linux desktop adapters use standard desktop tools (`wl-copy`/`wl-paste` or
    `xclip`, `notify-send`/`gdbus`, `xdg-open`, `systemd-inhibit`, `loginctl`,
    `ydotool`/`xdotool`, `playerctl`, `pactl`, `/sys/class/power_supply`).
  - Windows desktop adapters use native Win32/WinRT APIs for battery,
    clipboard, toast notifications, `http`/`https` URL opening, screensaver
    inhibit, workstation lock, and pointer/keyboard input (`SendInput`). Media
    (MPRIS) and system volume control are Linux-only.
- **Official peers on the same LAN / VLAN**:
  - An Android device running the official **KDE Connect** app.
  - A Linux desktop running official **`kdeconnect-kde`** (`kdeconnectd` and
    KDE Connect Settings / `kdeconnect-cli`).
  - Optionally a second peer to exercise multi-device discovery while one link
    is already active.
- **Disposable state and incoming directories** (never test against a real user
  profile or real `Downloads` folder).
- **Packet capture** (`tcpdump` on Linux or Wireshark/Npcap on Windows) for
  failure diagnostics.

### Firewall Rules

Allow UDP 1716 (discovery) and TCP 1716-1764 (control link 1716-1764, payload
transfers 1739-1764) on private/LAN networks:

Linux (`ufw`):

```sh
sudo ufw allow 1716/udp
sudo ufw allow 1716:1764/tcp
```

Windows (elevated PowerShell, private network profile only):

```powershell
netsh advfirewall firewall add rule name="Handfast (UDP 1716)" dir=in action=allow program="C:\Users\<you>\AppData\Local\Handfast\handfast.exe" protocol=UDP localport=1716 profile=private enable=yes
netsh advfirewall firewall add rule name="Handfast (TCP 1716-1764)" dir=in action=allow program="C:\Users\<you>\AppData\Local\Handfast\handfast.exe" protocol=TCP localport=1716-1764 profile=private enable=yes
```

## Build and Start

Linux:

```sh
cargo build --release -p handfast-daemon --features gui
mkdir -p /tmp/handfast-interop /tmp/handfast-interop-incoming
RUST_LOG=debug ./target/release/handfast daemon \
  --data-dir /tmp/handfast-interop \
  --incoming-dir /tmp/handfast-interop-incoming
```

Windows (PowerShell):

```powershell
cargo build --release -p handfast-daemon --features gui
New-Item -ItemType Directory -Force "$env:TEMP\handfast-interop", "$env:TEMP\handfast-interop-incoming" | Out-Null
$env:RUST_LOG = "debug"
.\target\release\handfast.exe daemon `
  --data-dir "$env:TEMP\handfast-interop" `
  --incoming-dir "$env:TEMP\handfast-interop-incoming"
```

Inspect the local identity in a second terminal:

```sh
./target/release/handfast identity --data-dir /tmp/handfast-interop
```

Confirm startup logs show:

```text
INFO TLS identity loaded fingerprint=<64 lowercase hex characters>
INFO TCP listener bound tcp_port=1716
INFO discovery listening address=0.0.0.0:1716
```

The fingerprint is public. Private keys must never appear in logs.

## 1. Discovery, Wire Framing, TLS, and Pairing

### Expected Behavior Matrix

| Check | Expected Handfast behavior | Expected official peer behavior |
| --- | --- | --- |
| Single-device discovery | Sends UDP identity announcements to subnet directed broadcasts + `255.255.255.255:1716`; logs `discovered device` and persists `devices_v1`. | Peer lists Handfast within one announce interval. |
| Multi-device discovery while connected | Pauses outbound UDP broadcasts while `active_links() > 0` because KDE Connect Android's `LanLinkProvider` dials a replacement TLS link on every received UDP broadcast (which would tear down active sessions and in-flight transfers). Still listens on UDP `1716` (`discovery.recv()`) and dials newly announcing peers immediately. | A second phone/desktop joining the LAN broadcasts its own UDP identity announcement, which Handfast receives and dials while keeping the first peer's session intact. |
| `Packet.id` interop | Stamps positive monotonic Unix-ms integer IDs; accepts both integer IDs (`kdeconnect-android`) and numeric string IDs (`kdeconnect-kde` `QString`). | Both Android and `kdeconnect-kde` parse every Handfast packet without JSON errors. |
| Android TLS link | Completes plaintext identity hello + TLS with `version=Some(TLSv1_2)`. | Official Android app caps TLS at 1.2. |
| Desktop TLS link | Completes plaintext identity hello + TLS with `version=Some(TLSv1_3)` (or 1.2 if configured) for both ECDSA and RSA certificates. | `kdeconnectd` shows Handfast as reachable. |
| Certificate CN validation | Requires exactly one CN matching `body.deviceId`. | Peer validates Handfast's certificate CN and pin. |
| Pairing & 8-char SAS `verificationKey` | Displays peer name, device ID, 64-hex certificate fingerprint, and the 8-character uppercase hex `verificationKey` (`SHA-256(max(spkiA, spkiB) || min(spkiA, spkiB) || timestamp)` in v8; timestamp omitted in v7). Waits up to 30 s. | Official Android and `kdeconnect-kde` show the **exact same** 8-character verification key. |
| Accept | Writes durable pin, sends `kdeconnect.pair` (`pair: true`), starts plugin session, runs `on_connect`. | Peer marks Handfast paired. |
| Reject | Sends `kdeconnect.pair` (`pair: false`), writes no pin. | Peer reports pairing rejected. |
| Restart | Reuses the persisted certificate (`TLS identity loaded` fingerprint unchanged). | Paired peer reconnects automatically without re-pairing. |
| Unpair (from either side) | Clears stored pin and manager pin, sends `pair: false`, stops session, runs `on_disconnect`. | Peer marks Handfast unpaired; subsequent traffic is blocked until re-paired. |
| Changed certificate | Rejects connection from a pinned device presenting a different cert and **retains** the existing pin. | Attacker/reinstalled peer cannot silently replace a pin. |
| Unpaired traffic | Drops all non-`kdeconnect.pair` packets before plugin dispatch. | Unpaired peer cannot trigger any plugin. |

### Step-by-Step Link & Pairing Checklist

1. **Android discovery & pairing**:
   - Start `handfast daemon` with `RUST_LOG=debug` and a fresh `--data-dir`.
   - Open KDE Connect on Android and verify Handfast appears.
   - Request pairing from Android.
   - Verify the Handfast prompt (`handfast status`, `handfast gui`, or daemon
     terminal) shows the Android name, device ID, 64-hex fingerprint, and an
     8-character `verificationKey` matching the key displayed on Android.
   - Accept via `y`, `handfast gui`, or `handfast pair --accept <device-id>`.
   - Verify debug log shows `version=Some(TLSv1_2)` and `pairing accepted`.
2. **`kdeconnect-kde` Desktop discovery & pairing**:
   - Keep Android connected and start `kdeconnectd` on a Linux peer (or test in
     a separate run).
   - Verify `kdeconnect-cli -l` / KDE Connect Settings discovers Handfast (either
     via its own startup broadcast, which Handfast dials immediately while
     keeping Android connected, or in a separate run).
   - Request pairing from `kdeconnect-kde` (or initiate from Handfast via
     `handfast pair --request <device-id>` or the **Pair** button in
     `handfast gui`), compare the 8-character verification key, and accept.
   - Verify debug log shows `version=Some(TLSv1_3)` (when offered) and no
     `Packet.id` parse warnings on `kdeconnect-kde`'s string-encoded packet IDs.
3. **Restart persistence**:
   - Stop `handfast daemon` (`handfast service stop` or `Ctrl+C`) and restart
     with the same `--data-dir`.
   - Confirm `TLS identity loaded` prints the exact same fingerprint and both
     peers reconnect without a new pairing prompt.
4. **Reject, unpair, and pin protection**:
   - With a fresh `--data-dir`, request pairing from a peer and reject it;
     confirm no pin is stored.
   - Pair again, then unpair from the peer (and repeat initiating unpair from
     Handfast with `handfast pair --unpair <device-id>` or GUI **Unpair**);
     confirm both sides clear the pin and stop the session.
   - Re-pair, reset the peer's app data (new cert, same device ID if possible)
     and reconnect; confirm Handfast refuses the link without clearing the pin.

## 2. Share and File Transfer

Run with explicit `--data-dir` and disposable `--incoming-dir` (or use
`scripts/interop-share.sh` / `scripts/interop-share.ps1`).

### Inbound from Android & `kdeconnect-kde`

1. **Single file**: Share a photo/document to Handfast. Confirm it appears in
   `--incoming-dir` with its original name, exact SHA-256 checksum, and no
   `.part` file remaining in `.handfast-tmp`.
2. **Duplicate filename**: Share a file with the same name again. Confirm the
   second file gets a ` (1)` suffix without overwriting the first.
3. **Empty file**: Share a 0-byte file. Confirm a 0-byte file is committed with
   no payload TCP connection.
4. **Large file (>100 MiB)**: Share a >100 MiB file. Confirm periodic
   `ShareProgress` events, completion within timeouts (Handfast's 8 s payload
   handshake/I/O timeouts stay inside Android's 10 s payload socket timeout),
   and matching checksum.
5. **Multi-file batch**: Share 3+ files in one batch (testing same-millisecond
   packet arrival and eager queued connects). Confirm all files arrive in order
   with no dropped files and no `.part` leftovers.
6. **Cancelled transfer**: Start a large file transfer and cancel it mid-flight
   on the sender. Confirm `.handfast-tmp` is cleaned up and `ShareFailed` is
   logged.
7. **Text share**: Share plain text. Confirm it lands on the local clipboard
   (Linux Wayland/X11 or Windows Win32 clipboard) and that **the text body never
   appears in `RUST_LOG=debug` logs** (length only).
8. **URL share**: Share an `https://` URL. Confirm the default browser opens it
   (Linux `xdg-open` or Windows `ShellExecuteW`) and the URL body is redacted
   from logs.
9. **Unsafe URL rejection**: Attempt to share a `file://` or `javascript:` URL
   (or send via testkit). Confirm Handfast drops it and launches nothing.

### Outbound from Handfast

1. Run `handfast share --device <peer-id> --data-dir <dir> <path>` with a
   regular file. Confirm exit code `0`, `sent <n> bytes to <peer-id>`, and
   exact byte match on Android / `kdeconnect-kde`.
2. Run `handfast share --device <peer-id> --data-dir <dir> --text "hello"` and
   `--url "https://example.com"`. Confirm clipboard/browser receives them on
   the peer and unsafe `file://` URLs are rejected.
3. Run `handfast share` with a 0-byte file. Confirm peer creates an empty file
   and Handfast binds no payload listener.
4. Run `handfast share` with a directory or missing path. Confirm exit code `1`
   and no `kdeconnect.share.request` packet sent.
5. On Unix, run `handfast share` as a different local user. Confirm peer
   credential check rejects the control connection.

## 3. Plugin Interoperability Matrix (Linux & Windows)

Test each plugin against official Android and/or `kdeconnect-kde` peers. Verify
expected platform availability:

| Plugin | Packet Types | Linux Check | Windows Check |
| --- | --- | --- | --- |
| **Ping** | `kdeconnect.ping` | Send ping from phone -> Handfast logs `Ping` event and displays a desktop notification (`notify-send`). Send outbound ping via `handfast ping --device <id> --message hi` or GUI **Ping** -> phone notifies. | Same as Linux (inbound ping displays a native Windows 11 Toast notification). |
| **Battery** | `kdeconnect.battery` | Connect on laptop -> phone shows Linux battery % and charging state; phone battery updates appear in Handfast (battery-less desktops omit outbound `kdeconnect.battery` so Android does not show `-1%`). | Connect on Windows laptop -> `GetSystemPowerStatus` reports % and charging state; desktops without a battery omit outbound `kdeconnect.battery` while still receiving phone battery updates. |
| **Clipboard** | `kdeconnect.clipboard`, `kdeconnect.clipboard.connect` | Copy text on phone -> appears in `wl-paste`/`xclip`; copy on Linux -> syncs to phone. Verify log redacts content. | Copy text on phone -> appears in Windows clipboard (`CF_UNICODETEXT`); copy on Windows -> syncs to phone. Verify log redacts content. |
| **Notifications** | `kdeconnect.notification`, `kdeconnect.notification.request` | Trigger notification on phone -> desktop notification shown (`notify-send`); dismiss on phone -> closed via `gdbus`. | Trigger notification on phone -> Windows toast appears; dismiss on phone -> removed from Action Center (`ToastNotificationManager.History.Remove`). |
| **Remote Input / Mousepad** | `kdeconnect.mousepad.request`, `kdeconnect.mousepad.keyboardstate`, `kdeconnect.mousepad.echo` | Use Android Remote Input: move cursor, single/double/right/middle click, drag, vertical/horizontal scroll, type Unicode text, press Enter/Backspace/Arrows/Ctrl+C (`ydotool`/`xdotool`). | Same gestures using native Win32 `SendInput`. Confirm mouse movement, clicks, scroll, special keys, and Unicode text work without UAC elevation on standard desktop windows. |
| **Lock Device** | `kdeconnect.lock`, `kdeconnect.lock.request` | Trigger Lock from phone -> locks session via `loginctl`. | Trigger Lock from phone -> locks workstation via `LockWorkStation`. |
| **Screensaver Inhibit** | Connection state (no packet type) | While paired/connected, verify `systemd-inhibit` holds idle inhibitor and releases cleanly on disconnect. | While paired/connected, verify `SetThreadExecutionState` prevents display/system sleep and restores `ES_CONTINUOUS` on disconnect. |
| **MPRIS / Media Control** | `kdeconnect.mpris`, `kdeconnect.mpris.request` | Start a media player supporting MPRIS (`playerctl`). Control play/pause, next/prev, seek, and volume from Android. | N/A on Windows (not advertised; no native SMTC backend yet). |
| **System Volume** | `kdeconnect.systemvolume`, `kdeconnect.systemvolume.request` | Adjust volume and mute sinks from Android (`pactl` on PulseAudio/PipeWire). | N/A on Windows (not advertised; no native WASAPI backend yet). |
| **RunCommand** | `kdeconnect.runcommand`, `kdeconnect.runcommand.request` | Configure an explicit command entry in `plugins.toml` (`[runcommand]`). Verify Android lists it with `canAddCommand: false` and executing it runs the allowlisted command only. | Same as Linux (configure Windows executable in `plugins.toml`). |
| **Contacts** | `kdeconnect.contacts.request_all_uids_timestamps`, `kdeconnect.contacts.request_vcards_by_uid`, `kdeconnect.contacts.response_*` | Run `handfast remote --device <id> contacts-sync` to pull contacts from Android (works out of the box with no local directory). Optionally configure `[contacts] directory = "/path/to/vcards"` in `plugins.toml` to serve local vCards (symlinks rejected). | Same as Linux (phone->desktop sync built-in; optional `[contacts] directory` for serving local vCards). |
| **Telephony / SMS** | `kdeconnect.telephony`, `kdeconnect.sms.*` | Receive call event from Android -> Handfast logs call state; request SMS conversations/messages from Android -> verify responses decode cleanly. Optional local ModemManager backend only when `[mmtelephony] enabled = true` in `plugins.toml`. | Receive call/SMS events from Android (no local ModemManager backend on Windows). |
| **SFTP (Client)** | `kdeconnect.sftp`, `kdeconnect.sftp.request` | Run `handfast remote --device <id> sftp` (with Android SFTP plugin enabled) -> verify Handfast receives host/port/user/password/path (`kdeconnect.sftp`, password redacted in logs). Inbound `sftp.request` from a peer is answered honestly with `serverRunning: false` (no local desktop SFTP server wired). | Same as Linux (client request only). |
| **Find My Phone** | `kdeconnect.findmyphone.request` | Run `handfast ring --device <id>` or click **Ring** in `handfast gui` -> phone rings. | Same as Linux. |

## Failure Capture

Attach all of the following to any interoperability bug report:

1. Full `handfast daemon` stderr with `RUST_LOG=debug` (do not truncate startup
   or handshake lines).
2. Peer logs:
   - Android: `adb logcat -d | grep -i kdeconnect > android.log`
   - `kdeconnect-kde`: `journalctl --user -u kdeconnectd -b > kdeconnectd.log`
     (or run `QT_LOGGING_RULES="kdeconnect.*=true" kdeconnectd`).
3. Packet capture covering UDP 1716 and TCP 1716-1764:
   `sudo tcpdump -i any -s 0 -w handfast-interop.pcap 'udp port 1716 or tcp portrange 1716-1764'`.
4. Output of `handfast identity --data-dir <dir>` and `handfast status --json --data-dir <dir>`.
5. Peer device ID, peer certificate CN, displayed 8-character `verificationKey`,
   and 64-character certificate fingerprint.
6. Handfast version/commit SHA, Android KDE Connect app version, `kdeconnect-kde`
   version, and host OS version.

**Never attach `state.db`** — it contains the device TLS private key.

## Release Interop Exit Criteria

Manual interoperability verification passes only when **all** of the following
are recorded against live official clients on Linux and Windows:

- Official Android app completes discovery, TLS 1.2 handshake, 8-character SAS
  pairing, restart reconnect, bidirectional unpair, ping, battery, clipboard,
  notifications, file/empty-file/>100 MiB/multi-file batch/text/URL share,
  remote input, lock, screensaver inhibit, and outbound `handfast share`.
- Official `kdeconnect-kde` desktop completes discovery (including while a first
  peer is connected), TLS 1.3 handshake, `Packet.id` string interop, 8-character
  SAS pairing, restart reconnect, and bidirectional file/text/URL share.
- Sensitive payloads (`Clipboard`, `ShareText`, `ShareUrl`) never appear in
  `RUST_LOG=debug` logs.
- Unsafe URL schemes (`file://`, `javascript:`), unpaired plugin packets, and
  changed certificates on pinned devices are all rejected.
